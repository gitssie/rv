//! Registration inputs and engine checkpoints. Secrets use RV's existing local cipher.
use crate::store::credentials::{seal, unseal};
use crate::{ConnectionId, StoreError, StorePaths};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS registration_settings(id INTEGER PRIMARY KEY CHECK(id=1), encrypted BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS registration_emails(id TEXT PRIMARY KEY,email TEXT NOT NULL COLLATE NOCASE UNIQUE,encrypted BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS registration_runs(id TEXT PRIMARY KEY,device_id TEXT NOT NULL,email_id TEXT NOT NULL REFERENCES registration_emails(id),proxy_id TEXT NOT NULL DEFAULT '',checkpoint BLOB,batch BLOB,projection TEXT NOT NULL DEFAULT '{}',created_at INTEGER NOT NULL DEFAULT(unixepoch()));
CREATE TABLE IF NOT EXISTS registration_events(run_id TEXT NOT NULL REFERENCES registration_runs(id),sequence INTEGER NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(run_id,sequence));";

fn check_start(
    db: &rusqlite::Connection,
    device: ConnectionId,
    email: &str,
) -> Result<(), StoreError> {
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
    let pending:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM registration_runs WHERE device_id=?1 AND (checkpoint IS NOT NULL OR json_extract(projection,'$.status') IS NULL OR json_extract(projection,'$.status') NOT IN ('completed','discarded')))",[device.to_string()],|r|r.get(0))?;
    if pending {
        return Err(StoreError::Invalid(
            "此手机有未完成注册，请先处理原记录".into(),
        ));
    }
    Ok(())
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Environment {
    pub uv: String,
    pub project: String,
    pub proxy_id: String,
    #[serde(default)]
    pub runtime_id: String,
}
/// Deliberately not Debug: the URL may contain mailbox credentials.
#[derive(Clone, Serialize, Deserialize)]
pub struct Email {
    pub id: String,
    pub email: String,
    pub username: String,
    pub code_url: String,
    pub imported_status: String,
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
        tx.commit()?;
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
    pub fn registration_runs(&self) -> Result<Vec<Run>, StoreError> {
        let db = self.connections.checkout(&self.database)?;
        let mut q=db.prepare("SELECT id,device_id,email_id,projection,checkpoint IS NOT NULL,proxy_id,batch FROM registration_runs ORDER BY created_at,rowid")?;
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
        device: ConnectionId,
        email: &str,
    ) -> Result<(), StoreError> {
        check_start(&*self.connections.checkout(&self.database)?, device, email)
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
            check_start(&tx, device, email)?;
            tx.execute("INSERT INTO registration_runs(id,device_id,email_id,checkpoint,proxy_id,batch) VALUES(?1,?2,?3,?4,?5,?6)",params![id,device.to_string(),email,blob,proxy,batch])?;
        }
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
        self.append_registration_event(
            id,
            value,
            matches!(value["status"].as_str(), Some("completed" | "discarded")),
        )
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
        let mut q=db.prepare("SELECT payload FROM (SELECT sequence,payload FROM registration_events WHERE run_id=?1 ORDER BY sequence DESC LIMIT 200) ORDER BY sequence")?;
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
        Ok(self.connections.checkout(&self.database)?.execute("INSERT INTO proxy_ip_history(ip,first_seen,proxy_id,owner_id) VALUES(?1,unixepoch()*1000,?2,?3) ON CONFLICT(ip) DO NOTHING",params![ip.to_string(),proxy,owner])?==1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
