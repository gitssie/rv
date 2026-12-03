use serde_json::Value;

/// Preserve the phone's bounded, module-sanitized Apple diagnostic in the UI.
pub fn apple_error_message(record: &Value, fallback: &str) -> String {
    if record["error"]["domain"] == "org.trollvnc.apple"
        && record["method"] == "enableICloud"
        && record["error"]["reason"] == "icloud_activation_limit"
    {
        return "此 iPhone 已达到免费 iCloud 账户激活数量上限，无法继续开通 iCloud".into();
    }
    if record["error"]["domain"] == "org.trollvnc.apple"
        && let Some(message) = record["error"]["message"].as_str()
        && message.chars().count() <= 1024
        && !message.trim().is_empty()
    {
        let message = message.trim();
        return if message == fallback {
            fallback.to_owned()
        } else {
            format!("{fallback}：{message}")
        };
    }
    fallback.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn icloud_authentication_failure_keeps_the_phone_diagnostic() {
        let record = json!({
            "method":"enableICloud", "status":"completed",
            "result":{"outcome":"failed", "stage":"authentication"},
            "error":{"domain":"org.trollvnc.apple", "code":8,
                "message":"AuthKit authentication failed (codes -7005; domains AKAuthenticationError; flags )."}
        });
        assert_eq!(apple_error_message(&record, "Apple 认证未完成"),
            "Apple 认证未完成：AuthKit authentication failed (codes -7005; domains AKAuthenticationError; flags ).");
    }

    #[test]
    fn missing_or_untrusted_messages_use_the_fallback() {
        for error in [json!({}), json!({"domain":"other", "message":"untrusted"}),
            json!({"domain":"org.trollvnc.apple", "message":"  "}),
            json!({"domain":"org.trollvnc.apple", "message":"x".repeat(1025)})] {
            assert_eq!(apple_error_message(&json!({"error":error}), "操作未完成"), "操作未完成");
        }
    }

    #[test]
    fn icloud_activation_limit_is_explicit_and_not_inferred_from_403() {
        let mut record = json!({"method":"enableICloud", "error":{
            "domain":"org.trollvnc.apple", "code":11,
            "reason":"icloud_activation_limit", "native_domain":"com.apple.appleaccount", "native_code":403,
            "message":"Apple reported that the maximum number of free accounts have been activated on this iPhone."
        }});
        assert_eq!(apple_error_message(&record, "Apple 原生操作失败"),
            "此 iPhone 已达到免费 iCloud 账户激活数量上限，无法继续开通 iCloud");
        record["error"].as_object_mut().unwrap().remove("reason");
        record["error"].as_object_mut().unwrap().remove("message");
        assert_eq!(apple_error_message(&record, "Apple 原生操作失败"), "Apple 原生操作失败");
    }
}
