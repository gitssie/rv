use serde_json::Value;

#[derive(Debug, PartialEq)]
pub struct BackupOverview {
    pub backup_count: u64,
    pub phone_count: u64,
    pub rv_count: u64,
    pub total_size_bytes: Option<u64>,
    pub latest_backup_at: Option<i64>,
}

/// Validate the summary without accepting a foreign Bundle or fabricated zeros.
pub fn parse_backup_overview(bundle: &str, value: &Value) -> Result<BackupOverview, String> {
    let invalid = || "备份统计返回无效，请更新手机服务后重试".to_owned();
    if !crate::valid_bundle_id(bundle)
        || value["format"] != "ShadowBackupOverview1"
        || value["bundle_id"].as_str() != Some(bundle)
    {
        return Err(invalid());
    }
    let backup_count = value["backup_count"].as_u64().ok_or_else(invalid)?;
    let phone_count = value["phone_count"].as_u64().ok_or_else(invalid)?;
    let rv_count = value["rv_count"].as_u64().ok_or_else(invalid)?;
    if phone_count.checked_add(rv_count) != Some(backup_count) {
        return Err(invalid());
    }
    let size = value.get("total_size_bytes").ok_or_else(invalid)?;
    let total_size_bytes = if size.is_null() {
        None
    } else {
        Some(size.as_u64().ok_or_else(invalid)?)
    };
    let date = value.get("latest_backup_at").ok_or_else(invalid)?;
    let latest_backup_at = if date.is_null() {
        None
    } else {
        Some(
            chrono::DateTime::parse_from_rfc3339(date.as_str().ok_or_else(invalid)?)
                .map_err(|_| invalid())?
                .timestamp(),
        )
    };
    Ok(BackupOverview {
        backup_count,
        phone_count,
        rv_count,
        total_size_bytes,
        latest_backup_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Value {
        json!({"format":"ShadowBackupOverview1","bundle_id":"test.app","backup_count":3,
            "phone_count":2,"rv_count":1,"total_size_bytes":4096,"latest_backup_at":"2026-11-16T01:02:03Z"})
    }
    #[test]
    fn accepts_aggregate_and_explicit_unknown_values() {
        let mut value = fixture();
        let result = parse_backup_overview("test.app", &value).unwrap();
        assert_eq!(
            (result.backup_count, result.total_size_bytes),
            (3, Some(4096))
        );
        assert!(result.latest_backup_at.is_some());
        value["total_size_bytes"] = Value::Null;
        value["latest_backup_at"] = Value::Null;
        let result = parse_backup_overview("test.app", &value).unwrap();
        assert_eq!(
            (result.total_size_bytes, result.latest_backup_at),
            (None, None)
        );
    }
    #[test]
    fn empty_aggregate_is_valid() {
        let value = json!({"format":"ShadowBackupOverview1","bundle_id":"test.app","backup_count":0,
            "phone_count":0,"rv_count":0,"total_size_bytes":0,"latest_backup_at":null});
        assert_eq!(
            parse_backup_overview("test.app", &value)
                .unwrap()
                .backup_count,
            0
        );
    }
    #[test]
    fn rejects_identity_count_and_nullable_field_errors() {
        for (key, replacement) in [
            ("format", json!("other")),
            ("bundle_id", json!("other.app")),
            ("backup_count", json!(4)),
            ("phone_count", json!(-1)),
            ("rv_count", json!(u64::MAX)),
            ("total_size_bytes", json!("unknown")),
            ("latest_backup_at", json!("not-a-date")),
        ] {
            let mut value = fixture();
            value[key] = replacement;
            assert!(parse_backup_overview("test.app", &value).is_err(), "{key}");
        }
        let mut value = fixture();
        value.as_object_mut().unwrap().remove("total_size_bytes");
        assert!(parse_backup_overview("test.app", &value).is_err());
    }
}
