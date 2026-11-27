//! Confirmed account-query fields stored alongside the existing Apple ID registry.
use super::WorkspaceStore;
use crate::StoreError;
use rusqlite::params;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppleProfileSave {
    Saved,
    NoAvailableData,
    AccountNotRegistered,
    Stale,
}

fn invalid() -> StoreError {
    StoreError::Invalid("Apple 账户资料不完整或归属不一致".into())
}

fn text(value: &Value, nullable: bool) -> Result<Value, StoreError> {
    if nullable && value.is_null() {
        return Ok(Value::Null);
    }
    value
        .as_str()
        .filter(|text| text.len() <= 4096 && !text.chars().any(char::is_control))
        .map(|text| json!(text))
        .ok_or_else(invalid)
}

fn section_data(kind: &str, data: &Value, apple_id: &str) -> Result<Value, StoreError> {
    if !data["apple_id"]
        .as_str()
        .is_some_and(|id| id.eq_ignore_ascii_case(apple_id))
    {
        return Err(invalid());
    }
    // Copy a fixed field list, never the complete native response or request.
    match kind {
        "name" => Ok(json!({
            "first_name":text(&data["first_name"], false)?,
            "middle_name":text(data.get("middle_name").ok_or_else(invalid)?, true)?,
            "last_name":text(&data["last_name"], false)?,
        })),
        "email" => {
            let addresses = data["reachable_emails"]
                .as_array()
                .filter(|a| a.len() <= 512)
                .ok_or_else(invalid)?;
            let addresses = addresses
                .iter()
                .map(|address| text(address, false))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({
                "primary_email":text(data.get("primary_email").ok_or_else(invalid)?, true)?,
                "reachable_emails":addresses,
                "forwarding_email":text(data.get("forwarding_email").ok_or_else(invalid)?, true)?,
            }))
        }
        _ => Err(invalid()),
    }
}

impl WorkspaceStore {
    /// Merge available sections from queryState; unavailable sections retain their
    /// last confirmed values. Profiles do not advance the credential CAS revision.
    pub fn save_apple_account_query(
        &mut self,
        state: &Value,
        observed_at: i64,
    ) -> Result<AppleProfileSave, StoreError> {
        if observed_at <= 0 {
            return Err(invalid());
        }
        let settings = &state["apple_settings"];
        if settings["status"] != "signed_in" {
            return Ok(AppleProfileSave::NoAvailableData);
        }
        let apple_id = settings["apple_id"]
            .as_str()
            .map(str::trim)
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 320
                    && !id.chars().any(|c| c.is_control() || c.is_whitespace())
            })
            .ok_or_else(invalid)?
            .to_lowercase();
        let mut sections = Vec::new();
        for kind in ["name", "email"] {
            if settings[kind]["status"] == "available" {
                sections.push((
                    format!("$.apple_profile.{kind}"),
                    json!({
                        "read_at":observed_at,
                        "source":"apple-query",
                        "data":section_data(kind, &settings[kind]["data"], &apple_id)?,
                    }),
                ));
            }
        }
        if sections.is_empty() {
            return Ok(AppleProfileSave::NoAvailableData);
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM apple_accounts WHERE apple_id=?1)",
            [&apple_id],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(AppleProfileSave::AccountNotRegistered);
        }
        let mut updated = 0;
        for (path, section) in sections {
            updated += tx.execute(
                "UPDATE apple_accounts SET params=json_set(params,?2,json(?3)),updated_at=MAX(updated_at,?4) WHERE apple_id=?1 AND COALESCE(json_extract(params,?2||'.read_at'),0)<=?4",
                params![apple_id, path, section.to_string(), observed_at],
            )?;
        }
        tx.commit()?;
        Ok(if updated > 0 {
            AppleProfileSave::Saved
        } else {
            AppleProfileSave::Stale
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StorePaths;

    fn state() -> Value {
        json!({"apple_settings":{"status":"signed_in","apple_id":"Owner@Example.test",
            "name":{"status":"available","data":{"apple_id":"owner@example.test","first_name":"First","middle_name":"","last_name":"Last","password":"must-not-copy"}},
            "email":{"status":"available","data":{"apple_id":"owner@example.test","primary_email":"owner@example.test","reachable_emails":["contact@example.test"],"forwarding_email":"contact@example.test","refresh_token":"must-not-copy"}}}})
    }

    #[test]
    fn snapshot_merges_survives_reopen_and_does_not_conflict_with_password_updates() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let mut store = WorkspaceStore::open(&paths).unwrap();
        let original = store
            .prepare_apple_login(
                "owner@example.test",
                "Original123",
                None,
                None,
                &json!({"region":"FR"}),
            )
            .unwrap()
            .account;
        assert_eq!(
            store.save_apple_account_query(&state(), 100).unwrap(),
            AppleProfileSave::Saved
        );
        // The credential owner can complete its CAS using the original revision.
        let account = store.apple_login_succeeded(&original).unwrap();
        assert_eq!(account.original_password, "Original123");
        assert_eq!(account.params["region"], "FR");
        assert_eq!(
            account.params["apple_profile"]["email"]["data"]["forwarding_email"],
            "contact@example.test"
        );
        assert!(!account.params.to_string().contains("must-not-copy"));
        drop(store);
        let mut store = WorkspaceStore::open(&paths).unwrap();
        assert_eq!(
            store
                .query_apple_accounts("contact@example.test")
                .unwrap()
                .len(),
            1
        );
        let mut partial = state();
        partial["apple_settings"]["name"]["status"] = json!("error");
        partial["apple_settings"]["email"]["data"]["reachable_emails"] = json!([]);
        partial["apple_settings"]["email"]["data"]["forwarding_email"] = Value::Null;
        assert_eq!(
            store.save_apple_account_query(&partial, 200).unwrap(),
            AppleProfileSave::Saved
        );
        assert_eq!(
            store.save_apple_account_query(&state(), 150).unwrap(),
            AppleProfileSave::Saved
        );
        let profile = store
            .apple_account("OWNER@example.test")
            .unwrap()
            .unwrap()
            .params["apple_profile"]
            .clone();
        assert_eq!(profile["name"]["read_at"], 150);
        assert_eq!(profile["email"]["read_at"], 200);
        assert_eq!(profile["email"]["data"]["reachable_emails"], json!([]));
        assert!(profile["email"]["data"]["forwarding_email"].is_null());
        assert_eq!(
            store.save_apple_account_query(&state(), 50).unwrap(),
            AppleProfileSave::Stale
        );
    }

    #[test]
    fn conflicting_or_unavailable_data_does_not_create_or_overwrite_account() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = WorkspaceStore::open(&StorePaths::in_dir(dir.path().into())).unwrap();
        assert_eq!(
            store.save_apple_account_query(&state(), 100).unwrap(),
            AppleProfileSave::AccountNotRegistered
        );
        assert!(store.apple_accounts().unwrap().is_empty());
        store
            .prepare_apple_login("owner@example.test", "Original123", None, None, &json!({}))
            .unwrap();
        let mut bad = state();
        bad["apple_settings"]["email"]["data"]["apple_id"] = json!("other@example.test");
        assert!(store.save_apple_account_query(&bad, 200).is_err());
        assert_eq!(
            store
                .apple_account("owner@example.test")
                .unwrap()
                .unwrap()
                .params,
            json!({})
        );
        let mut incomplete = state();
        incomplete["apple_settings"]["email"]["data"].as_object_mut().unwrap().remove("forwarding_email");
        assert!(store.save_apple_account_query(&incomplete, 200).is_err());
        bad["apple_settings"]["status"] = json!("conflict");
        assert_eq!(
            store.save_apple_account_query(&bad, 200).unwrap(),
            AppleProfileSave::NoAvailableData
        );
    }
}
