//! Password form defaults from the current managed account. No network or account writes.
use super::{OperationSpec, parse_operation};
use rv_core::workspace::AppleAccount;

pub fn password_operation(id: &str) -> bool {
    matches!(
        id,
        "store-login" | "cloud-login" | "findmy-off" | "apple-password-change"
    )
}

pub fn target_account(
    spec: &'static OperationSpec,
    text: &str,
    state: Option<&serde_json::Value>,
) -> Option<String> {
    if !password_operation(spec.id) {
        return None;
    }
    let id = if spec.id == "store-login" {
        parse_operation(spec, text).ok()?.params["apple_id"]
            .as_str()?
            .to_owned()
    } else {
        super::account::current_account(spec.method, state?).ok()?
    };
    let id = id.trim().to_lowercase();
    (!id.is_empty()).then_some(id)
}

fn named_text(params: &serde_json::Map<String, serde_json::Value>) -> String {
    params
        .iter()
        .filter_map(|(key, value)| value.as_str().map(|v| format!("{key}={v}")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Normalize pasted credentials and add the host-only login preference.
pub fn login_text(text: &str, auto_change_password: bool) -> Result<String, String> {
    let spec = super::OPERATIONS.iter().find(|spec| spec.id == "store-login").unwrap();
    let mut parsed = parse_operation(spec, text)?;
    if let Some(url) = parsed.code_url {
        parsed.params["code_url"] = serde_json::json!(url);
    }
    parsed.params["auto_change_password"] = serde_json::json!(auto_change_password.to_string());
    Ok(named_text(parsed.params.as_object().unwrap()))
}

pub fn fill_text(
    spec: &'static OperationSpec,
    text: &str,
    account: &AppleAccount,
) -> Option<String> {
    if !password_operation(spec.id) {
        return None;
    }
    if spec.id == "cloud-login" {
        return text.is_empty().then(|| account.password.clone());
    }
    if spec.id == "findmy-off" && text.is_empty() {
        return Some(format!("password={}", account.password));
    }
    let mut parsed = parse_operation(spec, text).ok()?;
    if parsed.params["password"]
        .as_str()
        .is_some_and(|v| !v.is_empty())
    {
        return None;
    }
    parsed.params["password"] = serde_json::json!(account.password);
    if let Some(url) = parsed
        .code_url
        .or_else(|| account.verification_code_url.clone())
        && spec.fields.contains(&"code_url?")
    {
        parsed.params["code_url"] = serde_json::json!(url);
    }
    Some(named_text(parsed.params.as_object()?))
}

/// Retain explicitly changed credentials, but never carry unchanged credentials to a new ID.
pub fn changed_store_account_text(text: &str, previous: &str) -> Option<String> {
    let spec = super::OPERATIONS.iter().find(|s| s.id == "store-login")?;
    let mut current = parse_operation(spec, text).ok()?;
    let old = parse_operation(spec, previous).ok()?;
    if old.params["password"]
        .as_str()
        .is_some_and(|p| !p.is_empty())
        && current.params["password"] == old.params["password"]
    {
        current.params.as_object_mut()?.remove("password");
    }
    if current.code_url != old.code_url
        && let Some(url) = current.code_url
    {
        current.params["code_url"] = serde_json::json!(url);
    }
    Some(named_text(current.params.as_object()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::functions::OPERATIONS;
    use rv_core::workspace::{AppleAccountStatus, AppleInitStatus};
    use serde_json::{Value, json};

    #[test]
    fn login_checkbox_preserves_credentials_and_overrides_only_rotation_preference() {
        let text = login_text("demo@example.test----Password=123----https://code.example.test/get?id=1", false).unwrap();
        let parsed = parse_operation(spec("store-login"), &text).unwrap();
        assert_eq!(parsed.params["password"], "Password=123");
        assert_eq!(parsed.params["auto_change_password"], "false");
        assert_eq!(parsed.code_url.as_deref(), Some("https://code.example.test/get?id=1"));
        let checked = login_text(&text, true).unwrap();
        assert_eq!(parse_operation(spec("store-login"), &checked).unwrap().params["auto_change_password"], "true");
        assert!(parse_operation(spec("store-login"), "apple_id=demo@example.test\nauto_change_password=maybe").is_err());
    }

    fn spec(id: &str) -> &'static OperationSpec {
        OPERATIONS.iter().find(|s| s.id == id).unwrap()
    }
    fn account() -> AppleAccount {
        AppleAccount {
            apple_id: "managed@example.test".into(),
            password: "Current=Password----12".into(),
            original_password: "ObsoletePassword".into(),
            pending_password: Some("PendingPassword".into()),
            verification_code_url: Some("https://code.example.test/get?id=123".into()),
            device_id: None,
            params: json!({}),
            init_status: AppleInitStatus::Ready,
            account_status: AppleAccountStatus::Active,
            created_at: 0,
            updated_at: 0,
            first_login_at: None,
            last_login_at: None,
            password_changed_at: None,
            last_error_domain: None,
            last_error_code: None,
            last_error_message: None,
            last_checked_at: None,
            password_change_operation_id: None,
            note: String::new(),
            revision: 1,
        }
    }
    fn state() -> Value {
        json!({
            "app_store":{"status":"signed_in","account":{"apple_id":"Store@Example.test","authenticated":true}},
            "icloud":{"status":"signed_in","account":{"apple_id":"Cloud@Example.test"}},
            "identity":{"status":"signed_in","account":{"apple_id":"Cloud@Example.test"}}
        })
    }
    #[test]
    fn targets_the_operation_domain_and_rejects_conflicting_identity() {
        let mut state = state();
        assert_eq!(
            target_account(spec("cloud-login"), "", Some(&state)).as_deref(),
            Some("store@example.test")
        );
        assert_eq!(
            target_account(spec("findmy-off"), "", Some(&state)).as_deref(),
            Some("cloud@example.test")
        );
        assert_eq!(
            target_account(spec("apple-password-change"), "", Some(&state)).as_deref(),
            Some("cloud@example.test")
        );
        state["identity"]["account"]["apple_id"] = json!("other@example.test");
        assert_eq!(
            target_account(spec("apple-password-change"), "", Some(&state)),
            None
        );
        state["app_store"]["account"]["authenticated"] = json!(false);
        assert_eq!(target_account(spec("cloud-login"), "", Some(&state)), None);
        assert_eq!(
            target_account(spec("store-login"), "  Managed@Example.test  ", None).as_deref(),
            Some("managed@example.test")
        );
    }
    #[test]
    fn fills_current_password_and_round_trips_special_characters() {
        let account = account();
        for id in [
            "cloud-login",
            "findmy-off",
            "apple-password-change",
            "store-login",
        ] {
            let spec = spec(id);
            let input = if id == "store-login" {
                "managed@example.test"
            } else {
                ""
            };
            let value = fill_text(spec, input, &account).unwrap();
            let parsed = if id == "cloud-login" {
                format!("password={value}")
            } else {
                value
            };
            let parsed = parse_operation(spec, &parsed).unwrap();
            assert_eq!(parsed.params["password"], account.password);
            assert!(parsed.params.get("new_password").is_none());
        }
    }
    #[test]
    fn account_switch_removes_unchanged_manual_or_saved_credentials() {
        let previous = "a@example.test----old-password----https://code.example.test/a";
        for changed in [
            "b@example.test----old-password----https://code.example.test/a",
            "apple_id=b@example.test\npassword=old-password\ncode_url=https://code.example.test/a",
        ] {
            let cleaned = changed_store_account_text(changed, previous).unwrap();
            let parsed = parse_operation(spec("store-login"), &cleaned).unwrap();
            assert_eq!(parsed.params["apple_id"], "b@example.test");
            assert!(parsed.params.get("password").is_none());
            assert!(parsed.code_url.is_none());
        }
        let pasted = "b@example.test----new-password----https://code.example.test/b";
        let cleaned = changed_store_account_text(pasted, previous).unwrap();
        let parsed = parse_operation(spec("store-login"), &cleaned).unwrap();
        assert_eq!(parsed.params["password"], "new-password");
        assert_eq!(
            parsed.code_url.as_deref(),
            Some("https://code.example.test/b")
        );
    }

    #[test]
    fn preserves_manual_password_and_verification_url() {
        let account = account();
        for id in ["cloud-login", "findmy-off", "apple-password-change"] {
            assert!(fill_text(spec(id), "manual-password", &account).is_none());
        }
        assert!(
            fill_text(
                spec("store-login"),
                "managed@example.test----manual-password",
                &account
            )
            .is_none()
        );
        let value = fill_text(
            spec("store-login"),
            "apple_id=managed@example.test\ncode_url=https://code.example.test/manual",
            &account,
        )
        .unwrap();
        assert_eq!(
            parse_operation(spec("store-login"), &value)
                .unwrap()
                .code_url
                .as_deref(),
            Some("https://code.example.test/manual")
        );
        assert!(!password_operation("email-add"));
        assert!(!password_operation("email-verify"));
    }
}
