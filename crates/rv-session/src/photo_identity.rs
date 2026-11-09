//! Fresh, read-only Active environment context over the authenticated ZXTouch client.
use crate::phone_http::PhoneHttpClient;
use rv_core::workspace::AppId;
use serde_json::json;

#[derive(Clone)]
pub struct PhotoIdentity {
    pub idfv: String,
    pub model: String,
    pub software: String,
}
impl std::fmt::Debug for PhotoIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhotoIdentity([redacted])")
    }
}
async fn active(client: &PhoneHttpClient, bundle: &str) -> Result<AppId, String> {
    let api = client.api();
    let service = api.app_state();
    let op = service
        .list(&json!({"bundle_id":bundle}))
        .await
        .map_err(|e| format!("读取 Active 环境失败：{e}"))?;
    let op = service
        .wait(op, std::time::Duration::from_secs(30))
        .await
        .map_err(|e| format!("读取 Active 环境失败：{e}"))?;
    let catalog = &op["result"];
    if catalog["bundle_id"] != bundle {
        return Err("Active 环境应用不匹配".into());
    }
    let id = AppId::from_idfv(catalog["current_idfv"].as_str().unwrap_or(""))
        .map_err(|_| "没有可用的 Active 环境".to_string())?;
    if !catalog["backups"].as_array().is_some_and(|rows| {
        rows.iter().any(|r| {
            r["idfv"] == id.as_str() || r["backup_id"] == format!("snapshot:{}", id.as_str())
        })
    }) {
        return Err("当前 Active 环境尚无备份，请先在 Shadow 保存备份".into());
    }
    Ok(id)
}
fn string<'a>(v: &'a plist::Value, key: &str) -> Option<&'a str> {
    v.as_dictionary()?.get(key)?.as_string()
}
pub async fn read(client: &PhoneHttpClient, bundle: &str) -> Result<PhotoIdentity, String> {
    if !crate::valid_bundle_id(bundle) {
        return Err("应用标识无效".into());
    }
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        let id = active(client, bundle).await?;
        let state =
            crate::read_shadow_state(client, &id, bundle, &format!("snapshot:{}", id.as_str()))
                .await?;
        let identity = plist::Value::from_reader(std::io::Cursor::new(
            state
                .payload("identity/state.plist")
                .ok_or("备份缺少指纹")?,
        ))
        .map_err(|_| "备份指纹格式无效")?;
        let fields = identity.as_dictionary().ok_or("备份指纹无效")?;
        let data = fields.get("data").ok_or("备份指纹缺少 data")?;
        if string(data, "VendorIdentifier") != Some(id.as_str()) {
            return Err("Active IDFV 与备份指纹不匹配".into());
        }
        let config = fields
            .get("configuration")
            .and_then(plist::Value::as_dictionary)
            .and_then(|d| d.get("System"))
            .ok_or("备份缺少系统指纹配置")?;
        let info = client
            .api()
            .device()
            .info(&json!({}))
            .await
            .map_err(|_| "读取设备上下文失败")?;
        let (model, software) = resolve_system(config, &info)?;
        if active(client, bundle).await? != id {
            return Err("处理期间 Active 环境已改变，请重新提交".into());
        }
        Ok(PhotoIdentity {
            idfv: id.as_str().into(),
            model: if model == "iPhone14,5" {
                "iPhone 13".into()
            } else {
                model
            },
            software,
        })
    })
    .await
    .map_err(|_| "读取当前环境指纹超时".to_string())?
}

fn resolve_system(
    config: &plist::Value,
    info: &serde_json::Value,
) -> Result<(String, String), String> {
    let physical = info["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("设备型号缺失")?;
    let result = match string(config, "Mode") {
        Some("native") => (
            physical.to_string(),
            info["os_version"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("系统版本缺失")?
                .to_string(),
        ),
        Some("profile") => match string(config, "ProfileID") {
            Some("iphone14-5_ios18.7.1_22H31")
                if physical == "iPhone14,5" || physical == "iPhone 13" =>
            {
                ("iPhone 13".into(), "18.7.1".into())
            }
            Some("iphone14-5_ios18.7.8_22H352")
                if physical == "iPhone14,5" || physical == "iPhone 13" =>
            {
                ("iPhone 13".into(), "18.7.8".into())
            }
            _ => return Err("当前系统指纹配置尚未支持，未使用物理系统版本替代".into()),
        },
        _ => return Err("当前系统指纹模式无效".into()),
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn config(mode: &str, profile: &str) -> plist::Value {
        let mut d = plist::Dictionary::new();
        d.insert("Mode".into(), mode.into());
        d.insert("ProfileID".into(), profile.into());
        plist::Value::Dictionary(d)
    }
    #[test]
    fn uses_active_profile_version_instead_of_physical_version() {
        let resolved = resolve_system(
            &config("profile", "iphone14-5_ios18.7.1_22H31"),
            &json!({"model":"iPhone14,5","os_version":"16.3"}),
        )
        .unwrap();
        assert_eq!(resolved, ("iPhone 13".into(), "18.7.1".into()));
    }
    #[test]
    fn unknown_or_mismatched_profile_never_falls_back() {
        assert!(
            resolve_system(
                &config("profile", "unknown"),
                &json!({"model":"iPhone14,5","os_version":"16.3"})
            )
            .is_err()
        );
        assert!(
            resolve_system(
                &config("profile", "iphone14-5_ios18.7.1_22H31"),
                &json!({"model":"iPhone12,1","os_version":"16.3"})
            )
            .is_err()
        );
    }
}
