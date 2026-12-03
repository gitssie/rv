//! Registration inputs and engine checkpoints. Secrets use RV's existing local cipher.
use crate::store::credentials::{seal, unseal};
use crate::{ConnectionId, StoreError, StorePaths};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS registration_page_settings(id INTEGER PRIMARY KEY CHECK(id=1),change_url TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS registration_settings(id INTEGER PRIMARY KEY CHECK(id=1), encrypted BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS registration_emails(id TEXT PRIMARY KEY,email TEXT NOT NULL COLLATE NOCASE UNIQUE,encrypted BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS registration_email_batches(id TEXT PRIMARY KEY,name TEXT NOT NULL,created_at INTEGER NOT NULL DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS registration_email_batch_members(batch_id TEXT NOT NULL REFERENCES registration_email_batches(id),email_id TEXT NOT NULL REFERENCES registration_emails(id),ordinal INTEGER NOT NULL,PRIMARY KEY(batch_id,email_id));
CREATE INDEX IF NOT EXISTS registration_email_batch_members_email ON registration_email_batch_members(email_id);
CREATE TABLE IF NOT EXISTS registration_runs(id TEXT PRIMARY KEY,device_id TEXT NOT NULL,email_id TEXT NOT NULL REFERENCES registration_emails(id),proxy_id TEXT NOT NULL DEFAULT '',checkpoint BLOB,batch BLOB,projection TEXT NOT NULL DEFAULT '{}',created_at INTEGER NOT NULL DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS registration_events(run_id TEXT NOT NULL REFERENCES registration_runs(id),sequence INTEGER NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(run_id,sequence));";

/// Python considers this specific, confirmed rejection a settled batch item.
pub fn email_already_registered(value: &Value) -> bool {
    value["status"] == "blocked"
        && value["phase"] == "blocked"
        && value["resume_state"] == "register_email_back"
        && value["error"]["code"] == "email_taken"
        && value["error"]["outcome_unknown"] == false
}
pub fn is_settled(value: &Value) -> bool {
    matches!(
        value["status"].as_str(),
        Some("completed" | "discarded" | "abandoned")
    ) || email_already_registered(value)
}

fn check_start(db: &rusqlite::Connection, email: &str) -> Result<(), StoreError> {
    let used: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM registration_runs WHERE email_id=?1)",
        [email],
        |r| r.get(0),
    )?;
    if used {
        return Err(StoreError::Invalid(
            "此邮箱已有执行记录，请使用原记录恢复".into(),
        ));
    }
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Environment {
    pub uv: String,
    pub project: String,
    #[serde(default)]
    pub runtime_id: String,
}
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PasswordStyle {
    #[default]
    Mixed,
    Lowercase,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CredentialRules {
    pub username_digits: u8,
    pub password_style: PasswordStyle,
}
impl Default for CredentialRules {
    fn default() -> Self {
        Self {
            username_digits: 3,
            password_style: PasswordStyle::Mixed,
        }
    }
}
impl CredentialRules {
    pub fn valid(self) -> bool {
        matches!(self.username_digits, 2..=4)
    }
}
/// Deliberately not Debug: the URL may contain mailbox credentials.
#[derive(Clone, Serialize, Deserialize)]
pub struct Email {
    pub id: String,
    pub email: String,
    pub username: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub rules: CredentialRules,
    pub code_url: String,
    pub imported_status: String,
}
#[derive(Clone)]
pub struct EmailBatch {
    pub id: String,
    pub name: String,
    pub email_ids: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub device_id: String,
    pub email_id: String,
    pub proxy_id: String,
    pub projection: Value,
    pub has_checkpoint: bool,
    pub batch: Option<Value>,
}

impl StorePaths {
    pub fn initialize_registration(&self) -> Result<(), StoreError> {
        self.ensure()?;
        let mut db = self.connections.checkout(&self.database)?;
        db.execute_batch(SCHEMA)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let has_batch:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('registration_runs') WHERE name='batch')",[],|row|row.get(0))?;
        if !has_batch {
            tx.execute_batch("ALTER TABLE registration_runs ADD COLUMN batch BLOB")?;
        }
        // Existing imports predate batch membership. Preserve them together,
        // without modifying any credentials, checkpoints or execution history.
        tx.execute("INSERT OR IGNORE INTO registration_email_batches(id,name) SELECT 'legacy','历史导入' WHERE EXISTS(SELECT 1 FROM registration_emails e WHERE NOT EXISTS(SELECT 1 FROM registration_email_batch_members m WHERE m.email_id=e.id))", [])?;
        tx.execute("INSERT INTO registration_email_batch_members(batch_id,email_id,ordinal) SELECT 'legacy',e.id,e.rowid FROM registration_emails e WHERE NOT EXISTS(SELECT 1 FROM registration_email_batch_members m WHERE m.email_id=e.id)", [])?;
        tx.commit()?;
        Ok(())
    }
    pub fn registration_change_url(&self) -> Result<String, StoreError> {
        Ok(self
            .connections
            .checkout(&self.database)?
            .query_row(
                "SELECT change_url FROM registration_page_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }
    pub fn save_registration_change_url(&self, value: &str) -> Result<(), StoreError> {
        self.connections.checkout(&self.database)?.execute(
            "INSERT INTO registration_page_settings VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET change_url=excluded.change_url", [value],
        )?;
        Ok(())
    }
    pub fn registration_environment(&self) -> Result<Environment, StoreError> {
        let db = self.connections.checkout(&self.database)?;
        let blob: Option<Vec<u8>> = db
            .query_row(
                "SELECT encrypted FROM registration_settings WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        blob.map(|v| {
            Ok(serde_json::from_slice(&unseal(
                "registration-settings",
                v,
            )?)?)
        })
        .unwrap_or(Ok(Environment::default()))
    }
    pub fn save_registration_environment(&self, value: &Environment) -> Result<(), StoreError> {
        let blob = seal("registration-settings", &serde_json::to_vec(value)?)?;
        self.connections.checkout(&self.database)?.execute("INSERT INTO registration_settings VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET encrypted=excluded.encrypted",[blob])?;
        Ok(())
    }
    pub fn registration_emails(&self) -> Result<Vec<Email>, StoreError> {
        let db = self.connections.checkout(&self.database)?;
        let mut q = db.prepare("SELECT id,encrypted FROM registration_emails ORDER BY rowid")?;
        q.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?
        .map(|r| {
            let (id, blob) = r?;
            Ok(serde_json::from_slice(&unseal(
                &format!("registration-email:{id}"),
                blob,
            )?)?)
        })
        .collect()
    }
    /// Atomic import; never overwrites an existing address or its execution history.
    pub fn import_registration_emails(&self, emails: &[Email]) -> Result<usize, StoreError> {
        let mut db = self.connections.checkout(&self.database)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut added = 0;
        for email in emails {
            let blob = seal(
                &format!("registration-email:{}", email.id),
                &serde_json::to_vec(email)?,
            )?;
            added += tx.execute(
                "INSERT OR IGNORE INTO registration_emails VALUES(?1,?2,?3)",
                params![email.id, email.email, blob],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }
    pub fn registration_email_batches(&self) -> Result<Vec<EmailBatch>, StoreError> {
        let db = self.connections.checkout(&self.database)?;
        let mut query = db.prepare(
            "SELECT id,name FROM registration_email_batches ORDER BY created_at DESC,rowid DESC",
        )?;
        let mut members = db.prepare("SELECT email_id FROM registration_email_batch_members WHERE batch_id=?1 ORDER BY ordinal,rowid")?;
        query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .map(|row| {
                let (id, name) = row?;
                let email_ids = members
                    .query_map([&id], |row| row.get(0))?
                    .collect::<Result<Vec<String>, _>>()?;
                Ok(EmailBatch {
                    id,
                    name,
                    email_ids,
                })
            })
            .collect()
    }
    /// Each import has independent membership; repeated addresses reuse their
    /// saved credentials and history instead of being moved out of older batches.
    pub fn import_registration_email_batch(
        &self,
        name: &str,
        emails: &[Email],
    ) -> Result<String, StoreError> {
        let id = uuid::Uuid::new_v4().to_string();
        let name = if name.trim().is_empty() {
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
        } else {
            name.trim().to_owned()
        };
        let mut db = self.connections.checkout(&self.database)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO registration_email_batches(id,name) VALUES(?1,?2)",
            params![id, name],
        )?;
        for (ordinal, email) in emails.iter().enumerate() {
            let blob = seal(
                &format!("registration-email:{}", email.id),
                &serde_json::to_vec(email)?,
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO registration_emails VALUES(?1,?2,?3)",
                params![email.id, email.email, blob],
            )?;
            // Resolve by address, not an incoming row ID, when this address was
            // already imported by a different file or batch.
            let saved_id: String = tx.query_row(
                "SELECT id FROM registration_emails WHERE email=?1 COLLATE NOCASE",
                [&email.email],
                |row| row.get(0),
            )?;
            tx.execute("INSERT OR IGNORE INTO registration_email_batch_members(batch_id,email_id,ordinal) VALUES(?1,?2,?3)", params![id,saved_id,ordinal as i64])?;
        }
        tx.commit()?;
        Ok(id)
    }
    pub fn registration_runs(&self) -> Result<Vec<Run>, StoreError> {
        let db = self.connections.checkout(&self.database)?;
        let mut q=db.prepare("SELECT id,device_id,email_id,projection,(checkpoint IS NOT NULL AND json_extract(projection,'$.status') IS NOT 'abandoned'),proxy_id,batch FROM registration_runs ORDER BY created_at,rowid")?;
        q.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, String>(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get::<_, Option<Vec<u8>>>(6)?,
            ))
        })?
        .map(|r| {
            let (id, device_id, email_id, p, has_checkpoint, proxy_id, batch) = r?;
            let batch = batch
                .map(|bytes| -> Result<Value, StoreError> {
                    Ok(serde_json::from_slice(&unseal(
                        &format!("registration-batch:{id}"),
                        bytes,
                    )?)?)
                })
                .transpose()?;
            Ok(Run {
                id,
                device_id,
                email_id,
                proxy_id,
                projection: serde_json::from_str(&p)?,
                has_checkpoint,
                batch,
            })
        })
        .collect()
    }
    pub fn validate_registration_start(
        &self,
        _device: ConnectionId,
        email: &str,
    ) -> Result<(), StoreError> {
        check_start(&*self.connections.checkout(&self.database)?, email)
    }
    /// The first engine save commits the run and its recoverable checkpoint
    /// together, before any phone mutation. Failed launch never consumes an email.
    pub fn begin_registration_checkpoint(
        &self,
        id: &str,
        device: ConnectionId,
        email: &str,
        proxy: &str,
        value: &Value,
    ) -> Result<(), StoreError> {
        let blob = seal(
            &format!("registration-run:{id}"),
            &serde_json::to_vec(value)?,
        )?;
        let batch = value
            .get("rv_batch")
            .map(|v| seal(&format!("registration-batch:{id}"), &serde_json::to_vec(v)?))
            .transpose()?;
        let mut db = self.connections.checkout(&self.database)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let binding: Option<(String, String)> = tx
            .query_row(
                "SELECT device_id,email_id FROM registration_runs WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((d, e)) = binding {
            if d != device.to_string() || e != email {
                return Err(StoreError::Invalid("执行记录身份冲突".into()));
            }
            tx.execute(
                "UPDATE registration_runs SET checkpoint=?2,batch=COALESCE(?3,batch) WHERE id=?1",
                params![id, blob, batch],
            )?;
        } else {
            check_start(&tx, email)?;
            tx.execute("INSERT INTO registration_runs(id,device_id,email_id,checkpoint,proxy_id,batch) VALUES(?1,?2,?3,?4,?5,?6)",params![id,device.to_string(),email,blob,proxy,batch])?;
        }
        tx.commit()?;
        Ok(())
    }
    /// Release local ownership while retaining the private checkpoint for diagnosis.
    pub fn abandon_registration_run(
        &self,
        id: &str,
        device: ConnectionId,
    ) -> Result<(), StoreError> {
        let mut db = self.connections.checkout(&self.database)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let projection: String = tx.query_row(
            "SELECT projection FROM registration_runs WHERE id=?1 AND device_id=?2",
            params![id, device.to_string()],
            |row| row.get(0),
        )?;
        if is_settled(&serde_json::from_str(&projection)?) {
            return Err(StoreError::Invalid("此执行记录已结束".into()));
        }
        let value = serde_json::json!({"status":"abandoned", "phase":"abandoned",
            "timestamp":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs(),
            "error":{"code":"user_abandoned", "outcome_unknown":true}});
        let payload = serde_json::to_string(&value)?;
        tx.execute(
            "UPDATE registration_runs SET projection=?2,batch=NULL WHERE id=?1",
            params![id, payload],
        )?;
        tx.execute("INSERT INTO registration_events SELECT ?1,COALESCE(MAX(sequence),0)+1,?2 FROM registration_events WHERE run_id=?1",params![id,payload])?;
        tx.commit()?;
        Ok(())
    }
    pub fn registration_checkpoint(&self, id: &str) -> Result<Value, StoreError> {
        let blob: Option<Vec<u8>> = self.connections.checkout(&self.database)?.query_row(
            "SELECT checkpoint FROM registration_runs WHERE id=?1",
            [id],
            |r| r.get(0),
        )?;
        let blob = blob.ok_or_else(|| StoreError::Invalid("原检查点不存在".into()))?;
        Ok(serde_json::from_slice(&unseal(
            &format!("registration-run:{id}"),
            blob,
        )?)?)
    }
    pub fn save_registration_checkpoint(&self, id: &str, value: &Value) -> Result<(), StoreError> {
        let blob = seal(
            &format!("registration-run:{id}"),
            &serde_json::to_vec(value)?,
        )?;
        let batch = value
            .get("rv_batch")
            .map(|v| seal(&format!("registration-batch:{id}"), &serde_json::to_vec(v)?))
            .transpose()?;
        if self.connections.checkout(&self.database)?.execute(
            "UPDATE registration_runs SET checkpoint=?2,batch=COALESCE(?3,batch) WHERE id=?1",
            params![id, blob, batch],
        )? != 1
        {
            return Err(StoreError::Invalid("注册记录不存在".into()));
        }
        Ok(())
    }
    pub fn finish_registration_checkpoint(&self, id: &str) -> Result<(), StoreError> {
        self.connections.checkout(&self.database)?.execute(
            "UPDATE registration_runs SET checkpoint=NULL WHERE id=?1",
            [id],
        )?;
        Ok(())
    }
    /// Only the bridge's allowlisted projection reaches this non-secret event history.
    pub fn record_registration_event(&self, id: &str, value: &Value) -> Result<(), StoreError> {
        self.append_registration_event(id, value, false)
    }
    /// Commit an account result and retire its checkpoint in the same transaction.
    pub fn record_registration_result(&self, id: &str, value: &Value) -> Result<(), StoreError> {
        self.append_registration_event(id, value, is_settled(value))
    }
    fn append_registration_event(
        &self,
        id: &str,
        value: &Value,
        finish: bool,
    ) -> Result<(), StoreError> {
        let mut db = self.connections.checkout(&self.database)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let json = serde_json::to_string(value)?;
        tx.execute("INSERT INTO registration_events SELECT ?1,COALESCE(MAX(sequence),0)+1,?2 FROM registration_events WHERE run_id=?1",params![id,json])?;
        tx.execute(
            "UPDATE registration_runs SET projection=?2,checkpoint=CASE WHEN ?3 THEN NULL ELSE checkpoint END WHERE id=?1",
            params![id, json,finish],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn registration_events(&self, id: &str) -> Result<Vec<Value>, StoreError> {
        let db = self.connections.checkout(&self.database)?;
        let mut q = db
            .prepare("SELECT payload FROM registration_events WHERE run_id=?1 ORDER BY sequence")?;
        q.query_map([id], |r| r.get::<_, String>(0))?
            .map(|r| Ok(serde_json::from_str(&r?)?))
            .collect()
    }
    pub fn claim_registration_ip(
        &self,
        ip: std::net::Ipv4Addr,
        proxy: &str,
        owner: &str,
    ) -> Result<bool, StoreError> {
        // Phone egress can be recorded without an RV-managed proxy. An empty
        // string is not a proxy row and violates the shared history foreign key.
        let proxy = (!proxy.is_empty()).then_some(proxy);
        Ok(self.connections.checkout(&self.database)?.execute("INSERT INTO proxy_ip_history(ip,first_seen,proxy_id,owner_id) VALUES(?1,unixepoch()*1000,?2,?3) ON CONFLICT(ip) DO NOTHING",params![ip.to_string(),proxy,owner])?==1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn batch_fixture_email(id: &str) -> Email {
        Email {
            id: id.into(),
            email: format!("{id}@example.test"),
            username: "maple123".into(),
            password: Some("fixture-only".into()),
            rules: Default::default(),
            code_url: "https://example.test/code".into(),
            imported_status: "待注册".into(),
        }
    }
    #[test]
    fn import_batches_preserve_membership_order_credentials_and_runs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let first = paths
            .import_registration_email_batch(
                " 第一批 ",
                &[batch_fixture_email("a"), batch_fixture_email("b")],
            )
            .unwrap();
        let device = ConnectionId::new();
        paths
            .begin_registration_checkpoint(
                "run",
                device,
                "a",
                "",
                &serde_json::json!({"state":"register"}),
            )
            .unwrap();
        let mut repeated = batch_fixture_email("new-id");
        repeated.email = "A@example.test".into();
        repeated.password = Some("must-not-overwrite".into());
        let second = paths
            .import_registration_email_batch(
                "第二批",
                &[batch_fixture_email("c"), repeated, batch_fixture_email("c")],
            )
            .unwrap();
        let batches = paths.registration_email_batches().unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].id, second);
        assert_eq!(batches[0].email_ids, ["c", "a"]);
        assert_eq!(batches[1].id, first);
        assert_eq!(batches[1].name, "第一批");
        assert_eq!(batches[1].email_ids, ["a", "b"]);
        let saved = paths.registration_emails().unwrap();
        assert_eq!(saved.len(), 3);
        assert_eq!(
            saved
                .iter()
                .find(|email| email.id == "a")
                .unwrap()
                .password
                .as_deref(),
            Some("fixture-only")
        );
        assert_eq!(
            paths.registration_checkpoint("run").unwrap()["state"],
            "register"
        );
        paths.initialize_registration().unwrap();
        assert_eq!(paths.registration_email_batches().unwrap().len(), 2);
    }
    #[test]
    fn historical_emails_migrate_once_and_empty_names_get_dates() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        paths
            .import_registration_emails(&[batch_fixture_email("old")])
            .unwrap();
        paths.initialize_registration().unwrap();
        paths.initialize_registration().unwrap();
        let batches = paths.registration_email_batches().unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].name, "历史导入");
        assert_eq!(batches[0].email_ids, ["old"]);
        let first = paths
            .import_registration_email_batch(" ", &[batch_fixture_email("new")])
            .unwrap();
        let second = paths
            .import_registration_email_batch("", &[batch_fixture_email("new")])
            .unwrap();
        assert_ne!(first, second);
        let reopened = StorePaths::in_dir(dir.path().into());
        let batches = reopened.registration_email_batches().unwrap();
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].id, second);
        assert!(
            chrono::NaiveDateTime::parse_from_str(&batches[0].name, "%Y-%m-%d %H:%M:%S").is_ok()
        );
    }
    #[test]
    fn failed_import_rolls_back_batch_and_members_together() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        paths
            .import_registration_email_batch("first", &[batch_fixture_email("a")])
            .unwrap();
        let mut conflicting = batch_fixture_email("a");
        conflicting.email = "different@example.test".into();
        assert!(
            paths
                .import_registration_email_batch(
                    "invalid",
                    &[batch_fixture_email("b"), conflicting]
                )
                .is_err()
        );
        assert_eq!(paths.registration_email_batches().unwrap().len(), 1);
        assert_eq!(paths.registration_emails().unwrap().len(), 1);
    }
    #[test]
    fn event_history_keeps_every_row_in_sequence_without_a_page_limit() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let email = Email {
            id: "mail".into(),
            email: "fixture@example.test".into(),
            username: "maple123".into(),
            password: None,
            rules: Default::default(),
            code_url: "https://example.test/code".into(),
            imported_status: "待注册".into(),
        };
        paths.import_registration_emails(&[email]).unwrap();
        paths
            .begin_registration_checkpoint(
                "run",
                ConnectionId::new(),
                "mail",
                "",
                &serde_json::json!({"state":"new"}),
            )
            .unwrap();
        for ordinal in 0..257 {
            paths
                .record_registration_event(
                    "run",
                    &serde_json::json!({"status":"running","ordinal":ordinal}),
                )
                .unwrap();
        }
        let events = paths.registration_events("run").unwrap();
        assert_eq!(events.len(), 257);
        assert!(
            events
                .iter()
                .enumerate()
                .all(|(ordinal, event)| event["ordinal"].as_u64() == Some(ordinal as u64))
        );
    }
    #[test]
    fn abandonment_keeps_checkpoint_history() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let make = |id: &str| Email {
            id: id.into(),
            email: format!("{id}@example.test"),
            username: "maple123".into(),
            password: None,
            rules: Default::default(),
            code_url: "https://example.test/code".into(),
            imported_status: "待注册".into(),
        };
        paths
            .import_registration_emails(&[make("old"), make("next")])
            .unwrap();
        let device = ConnectionId::new();
        let cp = serde_json::json!({"state":"prepare_check","private":"preserved"});
        paths
            .begin_registration_checkpoint("run", device, "old", "", &cp)
            .unwrap();
        // A saved checkpoint is history, not a device lock. A different email
        // can start without abandoning or modifying the previous engine state.
        assert!(paths.validate_registration_start(device, "next").is_ok());
        paths
            .begin_registration_checkpoint("next-run", device, "next", "", &cp)
            .unwrap();
        assert_eq!(paths.registration_checkpoint("run").unwrap(), cp);
        assert_eq!(paths.registration_checkpoint("next-run").unwrap(), cp);
        assert!(
            paths
                .abandon_registration_run("run", ConnectionId::new())
                .is_err()
        );
        paths.abandon_registration_run("run", device).unwrap();
        let run = paths
            .registration_runs()
            .unwrap()
            .into_iter()
            .find(|run| run.id == "run")
            .unwrap();
        assert_eq!(run.projection["status"], "abandoned");
        assert!(!run.has_checkpoint);
        assert!(paths.validate_registration_start(device, "next").is_err());
        assert!(paths.validate_registration_start(device, "old").is_err());
        assert_eq!(paths.registration_checkpoint("run").unwrap(), cp);
    }
    #[test]
    fn registration_ip_without_proxy_uses_global_history() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        let store = crate::workspace::WorkspaceStore::open(&paths).unwrap();
        let ip = std::net::Ipv4Addr::new(8, 8, 8, 8);
        assert!(
            paths
                .claim_registration_ip(ip, "", "registration-test")
                .unwrap()
        );
        assert!(!paths.claim_registration_ip(ip, "", "another-run").unwrap());
        let entries = store.proxy_ip_history().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].proxy_id, None);
    }
    #[test]
    fn confirmed_registered_email_settles_without_reusing_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let make = |id: &str| Email {
            id: id.into(),
            email: format!("{id}@example.test"),
            username: "maple123".into(),
            password: None,
            rules: Default::default(),
            code_url: "https://example.test/code".into(),
            imported_status: "待注册".into(),
        };
        paths
            .import_registration_emails(&[make("first"), make("next")])
            .unwrap();
        let device = ConnectionId::new();
        paths
            .begin_registration_checkpoint(
                "run",
                device,
                "first",
                "",
                &serde_json::json!({"state":"blocked"}),
            )
            .unwrap();
        let mut value = serde_json::json!({"status":"blocked","phase":"blocked","resume_state":"register_email_back",
            "error":{"code":"email_taken","outcome_unknown":true}});
        paths.record_registration_result("run", &value).unwrap();
        assert!(paths.validate_registration_start(device, "next").is_ok());
        assert!(paths.registration_runs().unwrap()[0].has_checkpoint);
        paths.finish_registration_checkpoint("run").unwrap();
        value["error"]["outcome_unknown"] = serde_json::json!(0);
        paths.record_registration_result("run", &value).unwrap();
        assert!(!is_settled(&value));
        assert!(paths.validate_registration_start(device, "next").is_ok());
        value["error"]["outcome_unknown"] = serde_json::json!(false);
        paths.record_registration_result("run", &value).unwrap();
        assert!(!paths.registration_runs().unwrap()[0].has_checkpoint);
        assert!(paths.validate_registration_start(device, "next").is_ok());
        assert!(paths.validate_registration_start(device, "first").is_err());
    }
    #[test]
    fn secrets_are_encrypted_and_duplicate_runs_cannot_reset_a_used_email() {
        let dir = tempfile::tempdir().unwrap();
        let p = StorePaths::in_dir(dir.path().into());
        crate::AddressBook::load(p.clone()).unwrap();
        p.initialize_registration().unwrap();
        let email = Email {
            id: "mail".into(),
            email: "a@example.test".into(),
            username: "maple1234".into(),
            password: None,
            rules: Default::default(),
            code_url: "https://example.test/secret".into(),
            imported_status: "待注册".into(),
        };
        assert_eq!(p.import_registration_emails(&[email.clone()]).unwrap(), 1);
        assert_eq!(p.import_registration_emails(&[email]).unwrap(), 0);
        let d = ConnectionId::new();
        p.validate_registration_start(d, "mail").unwrap();
        assert!(p.registration_runs().unwrap().is_empty());
        p.begin_registration_checkpoint(
            "run",
            d,
            "mail",
            "proxy",
            &serde_json::json!({"version":1}),
        )
        .unwrap();
        p.save_registration_checkpoint(
            "run",
            &serde_json::json!({"inputs":{"password":"private-secret"},"rv_batch":{"emails":["mail","next-pending"],"device_id":d.to_string()}}),
        )
        .unwrap();
        let db = p.connections.checkout(&p.database).unwrap();
        let blob: Vec<u8> = db
            .query_row("SELECT checkpoint FROM registration_runs", [], |r| r.get(0))
            .unwrap();
        assert!(!String::from_utf8_lossy(&blob).contains("private-secret"));
        drop(db);
        assert_eq!(
            p.registration_checkpoint("run").unwrap()["inputs"]["password"],
            "private-secret"
        );
        assert!(
            p.begin_registration_checkpoint(
                "other",
                d,
                "mail",
                "proxy",
                &serde_json::json!({"version":1})
            )
            .is_err()
        );
        p.record_registration_event("run", &serde_json::json!({"status":"blocked"}))
            .unwrap();
        assert_eq!(p.registration_events("run").unwrap().len(), 1);
        p.record_registration_result("run", &serde_json::json!({"status":"completed"}))
            .unwrap();
        assert!(!p.registration_runs().unwrap()[0].has_checkpoint);
        assert_eq!(
            p.registration_runs().unwrap()[0].projection["status"],
            "completed"
        );
        assert_eq!(p.registration_events("run").unwrap().len(), 2);
        assert_eq!(
            p.registration_runs().unwrap()[0].batch.as_ref().unwrap()["emails"][1],
            "next-pending"
        );
        assert!(p.registration_checkpoint("run").is_err());
        let db = p.connections.checkout(&p.database).unwrap();
        let batch: Vec<u8> = db
            .query_row(
                "SELECT batch FROM registration_runs WHERE id='run'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!String::from_utf8_lossy(&batch).contains("next-pending"));
    }
}
