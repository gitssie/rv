//! Read the same sources as goods/tools, without backup downloads or device writes.
use crate::phone_http::PhoneHttpClient;
use rv_photo::phone_metadata::PhoneMetadata;
use serde_json::{Value, json};
use std::time::Duration;

fn location(reply: &Value) -> Result<(f64, f64), String> {
    if reply["success"] != true
        || reply
            .get("error")
            .is_some_and(|v| !v.is_null() && v != false)
    {
        return Err("手机 IP 定位查询失败".into());
    }
    let number = |key: &str, limit: f64| {
        reply[key]
            .as_f64()
            .filter(|v| v.is_finite() && v.abs() <= limit)
            .ok_or_else(|| "手机 IP 定位坐标无效".to_string())
    };
    Ok((number("latitude", 90.)?, number("longitude", 180.)?))
}
fn timezone(reply: &Value) -> Option<rv_photo::photo_time::PhotoTimezone> {
    use rv_photo::photo_time::PhotoTimezone;
    let zone = &reply["timezone"];
    zone["id"]
        .as_str()
        .and_then(PhotoTimezone::from_name)
        .or_else(|| {
            zone["offset"]
                .as_i64()
                .and_then(|s| i32::try_from(s).ok())
                .filter(|s| s % 60 == 0)
                .and_then(PhotoTimezone::from_seconds)
        })
        .or_else(|| {
            zone["utc"]
                .as_str()
                .and_then(|value| {
                    chrono::DateTime::parse_from_rfc3339(&format!("2000-01-01T00:00:00{value}"))
                        .ok()
                })
                .and_then(|value| PhotoTimezone::from_seconds(value.offset().local_minus_utc()))
        })
}
fn software(reply: &Value, bundle: &str) -> Result<String, String> {
    if reply["bundle_id"] != bundle
        || reply["source"] != "stored_settings"
        || reply["available"] != true
        || reply["enabled"] != true
        || reply["fingerprint_config"]["System"]["Mode"] != "profile"
    {
        return Err("当前 App 的系统指纹不可用".into());
    }
    let profile = reply["fingerprint_config"]["System"]["ProfileID"]
        .as_str()
        .ok_or("缺少系统指纹 ProfileID")?;
    let re =
        regex::Regex::new(r"^[^\r\n]*_ios([0-9]+\.[0-9]+(?:\.[0-9]+)?)_[0-9A-Za-z]+$").unwrap();
    let captures = re.captures(profile).ok_or("无法识别系统指纹版本")?;
    Ok(captures[1].into())
}
pub async fn read(client: &PhoneHttpClient, bundle: &str) -> Result<PhoneMetadata, String> {
    if !crate::valid_bundle_id(bundle) {
        return Err("应用标识无效".into());
    }
    tokio::time::timeout(Duration::from_secs(70), async {
        let api = client.api();
        let op = api
            .app_state()
            .invoke("active-fingerprint", &json!({"bundle_id":bundle}))
            .await
            .map_err(|_| "读取当前 App 指纹失败")?;
        let op = api
            .app_state()
            .wait(op, Duration::from_secs(30))
            .await
            .map_err(|_| "读取当前 App 指纹失败")?;
        let software = software(&op["result"], bundle)?;
        let reply = api
            .post("/api/device/ip-info", &json!({}))
            .await
            .map_err(|_| "手机 IP 定位查询失败")?;
        let (latitude, longitude) = location(&reply)?;
        let timezone = timezone(&reply);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| "无法创建海拔查询客户端")?;
        let mut response = http
            .get("https://api.open-meteo.com/v1/elevation")
            .query(&[
                ("latitude", latitude.to_string()),
                ("longitude", longitude.to_string()),
            ])
            .send()
            .await
            .map_err(|_| "Open-Meteo 海拔查询失败")?
            .error_for_status()
            .map_err(|_| "Open-Meteo 海拔查询失败")?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "读取海拔结果失败")? {
            if body.len() + chunk.len() > 65536 {
                return Err("海拔查询结果过大".into());
            }
            body.extend(chunk);
        }
        let reply: Value = serde_json::from_slice(&body).map_err(|_| "海拔结果格式无效")?;
        let altitude = elevation(&reply)?;
        Ok(PhoneMetadata {
            latitude,
            longitude,
            altitude,
            software,
            timezone,
            time_adjustment: None,
        })
    })
    .await
    .map_err(|_| "读取手机照片信息超时".to_string())?
}
fn elevation(reply: &Value) -> Result<f64, String> {
    let values = reply["elevation"]
        .as_array()
        .filter(|v| v.len() == 1)
        .ok_or("海拔结果数量无效")?;
    values[0]
        .as_f64()
        .filter(|v| v.is_finite() && (-12000. ..=10000.).contains(v))
        .ok_or_else(|| "海拔结果无效".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn location_timezone_prefers_iana_for_date_specific_dst_and_accepts_fixed_fallbacks() {
        use rv_photo::photo_time::PhotoTimezone;
        assert!(matches!(
            timezone(&json!({"timezone":{"id":"Europe/Paris","offset":7200}})),
            Some(PhotoTimezone::Named(_))
        ));
        assert!(
            matches!(timezone(&json!({"timezone":{"id":"invalid","offset":20700}})),Some(PhotoTimezone::Fixed(v)) if v.local_minus_utc()==20700)
        );
        assert!(
            matches!(timezone(&json!({"timezone":{"utc":"-03:30"}})),Some(PhotoTimezone::Fixed(v)) if v.local_minus_utc()==-12600)
        );
        for value in [
            json!({}),
            json!({"timezone":{"offset":true}}),
            json!({"timezone":{"offset":999999}}),
            json!({"timezone":{"utc":"+99:99"}}),
        ] {
            assert!(timezone(&value).is_none());
        }
    }
    #[test]
    fn rejects_invalid_coordinates_and_nodata() {
        assert!(location(&json!({"success":true,"latitude":true,"longitude":1})).is_err());
        assert!(location(&json!({"success":false,"latitude":1,"longitude":1})).is_err());
        assert!(elevation(&json!({"elevation":[-99999]})).is_err());
        assert!(elevation(&json!({"elevation":[1,2]})).is_err());
    }
    #[test]
    fn uses_only_stored_profile_version() {
        let mut v = json!({"bundle_id":"test.app","source":"stored_settings","available":true,"enabled":true,"fingerprint_config":{"System":{"Mode":"profile","ProfileID":"iphone14-5_ios18.7.8_22H352"}}});
        assert_eq!(software(&v, "test.app").unwrap(), "18.7.8");
        v["enabled"] = json!(false);
        assert!(software(&v, "test.app").is_err());
    }
}
