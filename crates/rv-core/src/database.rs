//! Shared local database bootstrap. Legacy JSON and credential files are never read.
use crate::StoreError;
use rusqlite::Connection;
use std::{fs, path::Path, time::Duration};

/// Owned by StorePaths clones; no global idle connections outlive the workspace.
#[derive(Default, Debug)]
pub(crate) struct ConnectionPool {
    idle: std::sync::Mutex<Vec<Connection>>,
}
impl ConnectionPool {
    pub(crate) fn for_path(path: &Path) -> std::sync::Arc<Self> {
        use std::sync::{Arc, Mutex, OnceLock, Weak};
        static POOLS: OnceLock<Mutex<std::collections::HashMap<std::path::PathBuf, Weak<ConnectionPool>>>> = OnceLock::new();
        let key = path.parent().and_then(|parent|parent.canonicalize().ok())
            .zip(path.file_name()).map(|(parent,name)|parent.join(name))
            .unwrap_or_else(||path.to_path_buf());
        let mut pools = POOLS.get_or_init(Default::default).lock().unwrap();
        pools.retain(|_, pool| pool.strong_count() > 0);
        if let Some(pool) = pools.get(&key).and_then(Weak::upgrade) { return pool; }
        let pool = Arc::new(Self::default());
        pools.insert(key, Arc::downgrade(&pool));
        pool
    }
    pub(crate) fn checkout(self: &std::sync::Arc<Self>, path: &Path) -> Result<PooledConnection, StoreError> {
        let cached = self.idle.lock().unwrap().pop();
        let connection = match cached {
            Some(db) if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).ok() == Some(20) => db,
            _ => open(path)?,
        };
        Ok(PooledConnection { connection: Some(connection), pool: self.clone() })
    }
}
/// A connection has exactly one borrower. It returns to the pool only after
/// WorkspaceStore has published its committed events and dropped statements.
pub(crate) struct PooledConnection {
    connection: Option<Connection>,
    pool: std::sync::Arc<ConnectionPool>,
}
impl std::ops::Deref for PooledConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection { self.connection.as_ref().unwrap() }
}
impl std::ops::DerefMut for PooledConnection {
    fn deref_mut(&mut self) -> &mut Connection { self.connection.as_mut().unwrap() }
}
impl Drop for PooledConnection {
    fn drop(&mut self) {
        let Some(db) = self.connection.take() else { return; };
        // Hooks belong to the borrower, never to the next WorkspaceStore.
        let clean = db.update_hook(None::<fn(rusqlite::hooks::Action, &str, &str, i64)>).is_ok()
            && db.rollback_hook(None::<fn()>).is_ok();
        if !clean || (!db.is_autocommit() && db.execute_batch("ROLLBACK").is_err()) { return; }
        // TEMP triggers/tables are connection-local and must not leak to borrowers.
        let reset = (|| -> rusqlite::Result<()> {
            let objects = db.prepare("SELECT type,name FROM sqlite_temp_master WHERE type IN ('trigger','view','table') AND name NOT LIKE 'sqlite_%' ORDER BY CASE type WHEN 'trigger' THEN 0 WHEN 'view' THEN 1 ELSE 2 END")?
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            for (kind, name) in objects {
                db.execute_batch(&format!("DROP {} IF EXISTS temp.\"{}\"", kind, name.replace('"', "\"\"")))?;
            }
            Ok(())
        })();
        if reset.is_err() { return; }
        let mut idle = self.pool.idle.lock().unwrap();
        if idle.len() < 4 { idle.push(db); }
    }
}

pub(crate) fn open(path: &Path) -> Result<Connection, StoreError> {
    open_inner(path)
        .inspect_err(|error| tracing::error!(error=%error,"Local database initialization failed"))
}
fn open_inner(path: &Path) -> Result<Connection, StoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| StoreError::Invalid("数据库路径无效".into()))?;
    fs::create_dir_all(parent)?;
    // Never open/close a raw descriptor for a live SQLite database: on POSIX
    // that can release another connection's advisory locks.
    if !path.exists() {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)] {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(path) {
            Ok(file) => drop(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error.into()),
        }
    }
    let db = Connection::open(path)?;
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > 20 {
        return Err(StoreError::Invalid("数据库版本高于当前程序支持版本".into()));
    }
    if version == 0 {
        db.execute_batch(include_str!("schema.sql"))?;
    }
    if version < 2 {
        db.execute_batch(include_str!("workspace/offline.sql"))?;
    }
    if version < 3 {
        db.execute_batch(include_str!("workspace/proxies.sql"))?;
    }
    if version < 4 {
        db.execute_batch(include_str!("workspace/dismissed.sql"))?;
    }
    if version < 5 {
        db.execute_batch(include_str!("workspace/mailboxes.sql"))?;
    }
    if version < 6 {
        db.execute_batch(include_str!("workspace/ip_history.sql"))?;
    }
    if version < 7 {
        db.execute_batch(include_str!("workspace/apple_accounts.sql"))?;
    }
    if version < 8 {
        db.execute_batch(include_str!("workspace/tasks.sql"))?;
    }
    if version < 9 {
        db.execute_batch(include_str!("workspace/app_state/schema.sql"))?;
    }
    if version < 10 {
        initialize_tasks(&db)?;
    }
    if version < 11 {
        db.execute_batch(include_str!("workspace/execution.sql"))?;
    }
    if version < 12 {
        db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS proxy_engine_settings(id INTEGER PRIMARY KEY CHECK(id=1), executable TEXT NOT NULL); PRAGMA user_version=12; COMMIT;")?;
    }
    if version < 13 {
        db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS app_request_sessions(app_id TEXT NOT NULL REFERENCES app_instances(id) ON DELETE CASCADE,access_token_sha256 BLOB NOT NULL,session_id TEXT NOT NULL,PRIMARY KEY(app_id,access_token_sha256)); PRAGMA user_version=13; COMMIT;")?;
    }
    if version < 14 {
        db.execute_batch("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS app_token_sources(app_id TEXT PRIMARY KEY REFERENCES app_instances(id) ON DELETE CASCADE,device_id TEXT REFERENCES devices(id) ON DELETE SET NULL); PRAGMA user_version=14; COMMIT;")?;
    }
    if version < 15 {
        db.execute_batch(include_str!("workspace/login_credentials.sql"))?;
    }
    if version < 16 {
        db.execute_batch(include_str!("workspace/backup_search.sql"))?;
    }
    if version < 17 {
        let tx=rusqlite::Transaction::new_unchecked(&db,rusqlite::TransactionBehavior::Immediate)?;
        // Upgrade happens before UI projections are loaded; use only local catalogue dates.
        crate::workspace::WorkspaceStore::backfill_backup_creation_dates(&tx)?;
        tx.pragma_update(None,"user_version",17)?;
        tx.commit()?;
    }
    if version < 18 {
        db.execute_batch("BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS app_handoff_activation(
                app_id TEXT PRIMARY KEY REFERENCES app_instances(id) ON DELETE CASCADE,
                handoff_operation_id TEXT NOT NULL,
                native_operation_id TEXT
            ); PRAGMA user_version=18; COMMIT;")?;
    }
    if version < 19 {
        db.execute_batch("BEGIN IMMEDIATE; DROP INDEX IF EXISTS tasks_active;
            CREATE UNIQUE INDEX tasks_active ON tasks(app_id,(kind='refresh')) WHERE status='running';
            PRAGMA user_version=19; COMMIT;")?;
    }
    if version < 20 {
        let tx = rusqlite::Transaction::new_unchecked(&db, rusqlite::TransactionBehavior::Immediate)?;
        for column in ["recovery_email", "recovery_password"] {
            let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('mailbox_accounts') WHERE name=?1)", [column], |row|row.get(0))?;
            if !exists {
                tx.execute_batch(&format!("ALTER TABLE mailbox_accounts ADD COLUMN {column} TEXT NOT NULL DEFAULT '';"))?;
            }
        }
        tx.pragma_update(None, "user_version", 20)?;
        tx.commit()?;
    }
    Ok(db)
}

/// This feature has no legacy task data to migrate. Only an empty intermediate
/// task table can be rebuilt; unrelated tables and nonempty tasks are preserved.
fn initialize_tasks(db: &Connection) -> Result<(), StoreError> {
    db.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| {
        let columns = db
            .prepare("PRAGMA table_info(tasks)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        let complete = ["task_key", "depends_on", "enabled"]
            .iter()
            .all(|name| columns.iter().any(|column| column == name));
        if !complete && !columns.is_empty() {
            let count: i64 = db.query_row("SELECT count(*) FROM tasks", [], |r| r.get(0))?;
            if count != 0 {
                return Err(StoreError::Invalid(
                    "任务表结构不匹配且包含记录，已保留原数据，无法自动重建".into(),
                ));
            }
            tracing::warn!("Reinitializing empty intermediate task table");
            db.execute_batch("DROP TABLE tasks")?;
        }
        let schema = include_str!("workspace/tasks.sql")
            .replace("BEGIN IMMEDIATE;", "")
            .replace("PRAGMA user_version=8;", "")
            .replace("COMMIT;", "");
        db.execute_batch(&schema)?;
        db.pragma_update(None, "user_version", 10)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            db.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(error) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema20_preserves_saved_mailboxes_and_adds_recovery_fields() {
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("rv.sqlite3");
        let pool=ConnectionPool::for_path(&path);
        let db=pool.checkout(&path).unwrap();
        db.execute_batch("INSERT INTO mailbox_accounts(id,email,password,client_id,refresh_token) VALUES('mail','mail@example.test','pw','client','token');
            ALTER TABLE mailbox_accounts DROP COLUMN recovery_email;
            ALTER TABLE mailbox_accounts DROP COLUMN recovery_password;
            PRAGMA user_version=19;").unwrap();
        drop(db);
        let db=pool.checkout(&path).unwrap();
        let row:(String,String,String)=db.query_row("SELECT refresh_token,recovery_email,recovery_password FROM mailbox_accounts WHERE id='mail'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(row,("token".into(),String::new(),String::new()));
        assert_eq!(db.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),20);
    }
    #[test]
    fn schema19_upgrades_the_existing_single_running_task_index() {
        let dir=tempfile::tempdir().unwrap();let path=dir.path().join("rv.sqlite3");let pool=ConnectionPool::for_path(&path);
        let db=pool.checkout(&path).unwrap();
        db.execute_batch("DROP INDEX tasks_active; CREATE UNIQUE INDEX tasks_active ON tasks(app_id) WHERE status='running'; ALTER TABLE mailbox_accounts DROP COLUMN recovery_email; ALTER TABLE mailbox_accounts DROP COLUMN recovery_password; PRAGMA user_version=18;").unwrap();
        drop(db);
        let db=pool.checkout(&path).unwrap();
        assert_eq!(db.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),20);
        let sql:String=db.query_row("SELECT sql FROM sqlite_master WHERE name='tasks_active'",[],|r|r.get(0)).unwrap();
        assert!(sql.contains("kind='refresh'"));
    }
    #[test]
    fn pooled_connections_reuse_the_cache_and_clear_borrower_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rv.sqlite3");
        let pool = ConnectionPool::for_path(&path);
        let db = pool.checkout(&path).unwrap();
        assert!(std::sync::Arc::ptr_eq(&pool, &ConnectionPool::for_path(&path)));
        db.pragma_update(None, "cache_size", -12345).unwrap();
        db.execute_batch("CREATE TEMP TABLE borrower_local(value); BEGIN IMMEDIATE; INSERT INTO borrower_local VALUES(1);").unwrap();
        drop(db);
        let db = pool.checkout(&path).unwrap();
        assert_eq!(db.query_row("PRAGMA cache_size", [], |r| r.get::<_,i64>(0)).unwrap(), -12345);
        assert!(db.is_autocommit());
        assert_eq!(db.query_row("SELECT count(*) FROM sqlite_temp_master WHERE name='borrower_local'", [], |r|r.get::<_,i64>(0)).unwrap(), 0);
    }
    #[test]
    fn separate_borrowers_have_independent_connections_and_read_during_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rv.sqlite3");
        let pool = ConnectionPool::for_path(&path);
        let a = pool.checkout(&path).unwrap();
        let b = pool.checkout(&path).unwrap();
        a.pragma_update(None,"cache_size",-12345).unwrap();
        assert_ne!(b.query_row("PRAGMA cache_size",[],|r|r.get::<_,i64>(0)).unwrap(),-12345);
        a.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(b.query_row("SELECT count(*) FROM app_instances",[],|r|r.get::<_,i64>(0)).is_ok());
    }
}
