use super::*;
use crate::{ConnectionId, StoreError, StorePaths};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

fn backup_date(row: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(row["date"].as_str()?).ok()
        .map(|date|date.timestamp()).filter(|date|*date>0)
}

const COLUMNS: &str = "a.id,a.bundle_id,a.title,a.identity_key,a.tags,a.note,a.metadata,a.favorite,a.pinned,a.archived,a.position,a.group_name,a.created_at,a.updated_at,a.last_used_at,a.revision";
pub struct WorkspaceStore {
    pub(super) db: crate::database::PooledConnection,
    pub(super) changes: super::changes::ChangeTracker,
    pub(super) events: crate::events::EventBus,
}
impl Drop for WorkspaceStore {
    fn drop(&mut self) {
        self.publish_changes();
    }
}
impl WorkspaceStore {
    pub(crate) fn backfill_backup_creation_dates(db:&Connection)->Result<(),StoreError> {
        let mut dates=std::collections::HashMap::<String,i64>::new();
        let mut query=db.prepare("SELECT app_id,metadata FROM app_backups")?;
        for row in query.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))? {
            let (id,metadata)=row?;
            if let Some(date)=serde_json::from_str::<Value>(&metadata).ok().and_then(|row|backup_date(&row)) {
                dates.entry(id).and_modify(|old|*old=(*old).min(date)).or_insert(date);
            }
        }
        drop(query);
        for (id,date) in dates {
            db.execute("UPDATE app_instances SET created_at=?2,revision=revision+1 WHERE id=?1 AND created_at<>?2",params![id,date])?;
        }
        Ok(())
    }
    pub(super) fn publish_changes(&self) {
        self.changes.publish(&self.db, &self.events);
    }
    /// Trusted Bundle plugins own their schema and repositories in this database.
    /// The callback must not start/commit transactions or perform network I/O.
    pub fn business_transaction<T>(
        &mut self,
        action: impl FnOnce(&Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = action(&tx)?;
        tx.commit()?;
        self.publish_changes();
        Ok(result)
    }
    /// Short read snapshot for plugin projections; callbacks must not write or do I/O.
    pub fn business_read<T>(&self, action: impl FnOnce(&Connection) -> Result<T, StoreError>) -> Result<T, StoreError> {
        let tx = self.db.unchecked_transaction()?;
        let result = action(&tx)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn keepalive_switches(&self) -> Result<std::collections::HashMap<AppId, bool>, StoreError> {
        let mut stmt = self.db.prepare("SELECT app_id,max(enabled) FROM tasks WHERE kind='refresh' GROUP BY app_id")?;
        stmt.query_map([], |r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?)))?
            .map(|row| { let (id, enabled)=row?; Ok((AppId::from_idfv(&id)?,enabled)) }).collect()
    }
    /// A directory entry is not a complete imported account until state exists.
    /// Other partial records do not forbid completing the missing backup.
    pub fn needs_backup_state(&self,id:&AppId)->Result<bool,StoreError> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM app_instances a WHERE a.id=?1 AND a.bundle_id='lt.manodrabuziai.fr' AND a.archived=0 AND NOT EXISTS(SELECT 1 FROM app_states WHERE app_id=a.id))",[id.as_str()],|r|r.get(0))?)
    }
    /// Incomplete accounts linked to this live catalogue. Complete local accounts
    /// are never reimported merely because the phone directory changed.
    pub fn missing_backup_states(&self, device: ConnectionId, bundle: &str) -> Result<Vec<AppId>, StoreError> {
        let mut stmt = self.db.prepare("SELECT DISTINCT a.id FROM app_instances a JOIN app_backups b ON b.app_id=a.id WHERE b.device_id=?1 AND a.bundle_id=?2 AND a.bundle_id='lt.manodrabuziai.fr' AND a.archived=0 AND b.backup_id='snapshot:'||a.id AND NOT EXISTS(SELECT 1 FROM app_states s WHERE s.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM app_auth auth WHERE auth.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM app_token_sources ts WHERE ts.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM app_execution e WHERE e.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.app_id=a.id) ORDER BY a.id")?;
        stmt.query_map(params![device.to_string(),bundle], |r| r.get::<_,String>(0))?
            .map(|row| AppId::from_idfv(&row?).map_err(Into::into)).collect()
    }
    /// Presentation-only eligibility in one query. Actions still validate live state.
    pub fn rv_takeover_candidates(&self) -> Result<std::collections::HashSet<(AppId, ConnectionId)>, StoreError> {
        self.takeover_candidates_scoped(None)
    }
    pub fn rv_takeover_candidates_for(&self, ids: &[AppId]) -> Result<std::collections::HashSet<(AppId, ConnectionId)>, StoreError> {
        let ids = serde_json::to_string(&ids.iter().map(AppId::as_str).collect::<Vec<_>>())?;
        self.takeover_candidates_scoped(Some(&ids))
    }
    fn takeover_candidates_scoped(&self, ids: Option<&str>) -> Result<std::collections::HashSet<(AppId, ConnectionId)>, StoreError> {
        let scope = if ids.is_some() { "b.app_id IN(SELECT value FROM json_each(?1))" } else { "?1 IS NULL" };
        let mut stmt = self.db.prepare(&format!("SELECT b.app_id,b.device_id FROM app_backups b LEFT JOIN app_execution e ON e.app_id=b.app_id LEFT JOIN app_token_sources s ON s.app_id=b.app_id WHERE {scope} AND b.backup_id='snapshot:'||b.app_id AND COALESCE(e.mode,'rv')<>'to_phone' AND ((s.app_id IS NOT NULL AND s.device_id=b.device_id) OR (s.app_id IS NULL AND e.mode='phone' AND e.device_id=b.device_id) OR (s.app_id IS NULL AND COALESCE(e.mode,'rv')='rv' AND NOT EXISTS(SELECT 1 FROM app_auth auth WHERE auth.app_id=b.app_id) AND NOT EXISTS(SELECT 1 FROM app_states state WHERE state.app_id=b.app_id)))"))?;
        stmt.query_map([ids], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?)))?
            .map(|r| { let (app, device) = r?; Ok((AppId::from_idfv(&app)?, ConnectionId(uuid::Uuid::parse_str(&device).map_err(|_| StoreError::Invalid("设备ID无效".into()))?))) }).collect()
    }
    pub fn open(paths: &StorePaths) -> Result<Self, StoreError> {
        let db = paths.connections.checkout(&paths.database)?;
        let changes = super::changes::ChangeTracker::install(&db)?;
        let events = crate::events::workspace_bus(paths)?;
        Ok(Self {
            db,
            changes,
            events,
        })
    }
    pub fn delete_app(&mut self, id: &AppId) -> Result<(), StoreError> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO app_dismissed(id) VALUES(?1)",
            [id.as_str()],
        )?;
        tx.execute("DELETE FROM app_instances WHERE id=?1", [id.as_str()])?;
        tx.commit()?;
        self.publish_changes();
        Ok(())
    }
    pub fn load(&self, id: &AppId) -> Result<AppInstance, StoreError> {
        let mut stmt = self.db.prepare(&format!(
            "SELECT {COLUMNS} FROM app_instances a WHERE a.id=?1"
        ))?;
        let mut rows = stmt.query([id.as_str()])?;
        read(
            rows.next()?
                .ok_or_else(|| StoreError::Invalid("对象不存在".into()))?,
        )
    }
    /// Filter choices remain available independently of the current search.
    pub fn tags(&self) -> Result<Vec<String>, StoreError> {
        let mut statement = self.db.prepare(
            "SELECT DISTINCT tag.value FROM app_instances a, json_each(a.tags) tag ORDER BY tag.value COLLATE NOCASE, tag.value",
        )?;
        let tags = statement.query_map([], |row| row.get(0))?;
        tags.collect::<Result<_, _>>().map_err(Into::into)
    }
    /// Small tag membership cache. Partial updates query only their primary keys.
    pub fn app_tags(&self, ids: Option<&[AppId]>) -> Result<std::collections::HashMap<AppId, Vec<String>>, StoreError> {
        let ids=ids.map(|ids|serde_json::to_string(&ids.iter().map(AppId::as_str).collect::<Vec<_>>())).transpose()?;
        let scope=if ids.is_some() {"id IN(SELECT value FROM json_each(?1))"} else {"?1 IS NULL"};
        let mut stmt=self.db.prepare(&format!("SELECT id,tags FROM app_instances WHERE {scope}"))?;
        let mut rows=stmt.query([ids.as_deref()])?;
        let mut tags=std::collections::HashMap::new();
        while let Some(row)=rows.next()? {
            tags.insert(AppId::from_idfv(&row.get::<_,String>(0)?)?,serde_json::from_str(&row.get::<_,String>(1)?)?);
        }
        Ok(tags)
    }
    pub fn list(&self, query: &AppQuery<'_>) -> Result<Vec<AppInstance>, StoreError> {
        self.list_scoped(query, None)
    }
    /// Apply the same search/filter semantics, but read only these primary keys.
    pub fn list_for_ids(&self, query: &AppQuery<'_>, ids: &[AppId]) -> Result<Vec<AppInstance>, StoreError> {
        if ids.is_empty() { return Ok(vec![]); }
        let ids = serde_json::to_string(&ids.iter().map(AppId::as_str).collect::<Vec<_>>())?;
        self.list_scoped(query, Some(&ids))
    }
    fn list_scoped(&self, query: &AppQuery<'_>, ids: Option<&str>) -> Result<Vec<AppInstance>, StoreError> {
        let text = query.text.trim();
        // MATCH literals cannot inject FTS operators. Short Chinese queries use
        // LIKE on the FTS table, since the trigram index needs three characters.
        let search = if text.is_empty() {
            "1"
        } else if text.chars().count() >= 3 {
            "a.id IN (SELECT app_id FROM app_search WHERE app_search MATCH ?1 UNION SELECT app_id FROM app_backup_search WHERE app_backup_search MATCH ?1)"
        } else {
            "a.id IN (SELECT app_id FROM app_search WHERE title LIKE ?1 ESCAPE '\\' OR bundle_id LIKE ?1 ESCAPE '\\' OR tags LIKE ?1 ESCAPE '\\' OR note LIKE ?1 ESCAPE '\\' OR metadata LIKE ?1 ESCAPE '\\' OR group_name LIKE ?1 ESCAPE '\\' UNION SELECT app_id FROM app_backup_search WHERE title LIKE ?1 ESCAPE '\\' OR note LIKE ?1 ESCAPE '\\')"
        };
        let pattern = if text.chars().count() >= 3 {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            format!(
                "%{}%",
                text.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        };
        let filter = match query.filter {
            AppFilter::All => "a.archived=0",
            AppFilter::Favorites => "a.archived=0 AND a.favorite=1",
            AppFilter::Recent => "a.archived=0 AND a.last_used_at IS NOT NULL",
            AppFilter::Archived => "a.archived=1",
            AppFilter::Rv => "a.archived=0 AND NOT EXISTS(SELECT 1 FROM app_token_sources s WHERE s.app_id=a.id) AND (EXISTS(SELECT 1 FROM app_auth auth WHERE auth.app_id=a.id) OR EXISTS(SELECT 1 FROM app_states state WHERE state.app_id=a.id))",
            AppFilter::Phone => "a.archived=0 AND (EXISTS(SELECT 1 FROM app_token_sources s WHERE s.app_id=a.id) OR (NOT EXISTS(SELECT 1 FROM app_auth auth WHERE auth.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM app_states state WHERE state.app_id=a.id)))",
        };
        let scope = if ids.is_some() { "a.id IN(SELECT value FROM json_each(?4))" } else { "?4 IS NULL" };
        let mut stmt = self.db.prepare(&format!("SELECT {COLUMNS} FROM app_instances a WHERE {search} AND {filter}
            AND (?2 IS NULL OR EXISTS(SELECT 1 FROM json_each(a.tags) WHERE value=?2))
            AND (?3 IS NULL OR EXISTS(SELECT 1 FROM app_devices d WHERE d.app_id=a.id AND d.device_id=?3))
            AND {scope}
            ORDER BY a.created_at ASC,a.id ASC"))?;
        // ?1 must exist even when the text is empty so numbered bindings stay stable.
        let mut rows = stmt.query(params![
            pattern,
            query.tag,
            query.device_id.map(|v| v.to_string()), ids
        ])?;
        let mut apps = Vec::new();
        while let Some(row) = rows.next()? {
            apps.push(read(row)?);
        }
        Ok(apps)
    }
    /// RV message-window projection: skip phone sources and directory-only rows.
    pub fn rv_managed_apps(&self) -> Result<Vec<AppInstance>, StoreError> {
        self.managed_apps_scoped(None)
    }
    pub fn rv_managed_apps_for(&self, ids: &[AppId]) -> Result<Vec<AppInstance>, StoreError> {
        let ids=serde_json::to_string(&ids.iter().map(AppId::as_str).collect::<Vec<_>>())?;
        self.managed_apps_scoped(Some(&ids))
    }
    fn managed_apps_scoped(&self, ids: Option<&str>)->Result<Vec<AppInstance>,StoreError> {
        let scope=if ids.is_some() {"a.id IN(SELECT value FROM json_each(?1))"} else {"?1 IS NULL"};
        let mut stmt=self.db.prepare(&format!("SELECT {COLUMNS} FROM app_instances a WHERE {scope} AND a.archived=0 AND (EXISTS(SELECT 1 FROM app_auth auth WHERE auth.app_id=a.id) OR EXISTS(SELECT 1 FROM app_states state WHERE state.app_id=a.id)) AND NOT EXISTS(SELECT 1 FROM app_token_sources s WHERE s.app_id=a.id) ORDER BY a.created_at ASC,a.id ASC"))?;
        let mut rows=stmt.query([ids])?;
        let mut apps=Vec::new();
        while let Some(row)=rows.next()? { apps.push(read(row)?); }
        Ok(apps)
    }
    /// Edit existing objects only. Creation is exclusively via phone backups.
    pub fn save(&mut self, app: &AppInstance) -> Result<AppInstance, StoreError> {
        if app.title.trim().is_empty()
            || app.title.len() > 4096
            || app.note.len() > 65536
            || app.tags.len() > 128
            || app.tags.iter().any(|t| t.len() > 1024)
            || app.metadata.len() > 1024 * 1024
        {
            return Err(StoreError::Invalid("标题为空或字段过长".into()));
        }
        let _: Value = serde_json::from_str(&app.metadata)?;
        let mut result = app.clone();
        result.title = app.title.trim().to_owned();
        result.tags = app
            .tags
            .iter()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        result.tags.sort();
        result.tags.dedup();
        result.updated_at = now();
        result.revision += 1;
        if self.db.execute("UPDATE app_instances SET title=?2,identity_key=?3,tags=?4,note=?5,metadata=?6,favorite=?7,pinned=?8,archived=?9,position=?10,group_name=?11,updated_at=?12,last_used_at=CASE WHEN ?13 IS NULL THEN last_used_at WHEN last_used_at IS NULL OR ?13>last_used_at THEN ?13 ELSE last_used_at END,revision=?14 WHERE id=?1 AND bundle_id=?15 AND revision=?16",
            params![result.id.as_str(),result.title,result.identity_key,serde_json::to_string(&result.tags)?,result.note,result.metadata,result.favorite,result.pinned,result.archived,result.position,result.group_name,result.updated_at,result.last_used_at,result.revision,result.bundle_id,app.revision])?!=1 {
            return Err(StoreError::Conflict);
        }
        result.last_used_at = self.db.query_row(
            "SELECT last_used_at FROM app_instances WHERE id=?1",
            [result.id.as_str()],
            |row| row.get(0),
        )?;
        self.publish_changes();
        Ok(result)
    }
    /// Browsing is usage, not a content edit. Preserve update time and revision.
    pub fn record_use(&self, id: &AppId, timestamp: i64) -> Result<(), StoreError> {
        if self.db.execute(
            "UPDATE app_instances SET last_used_at=?2 WHERE id=?1",
            params![id.as_str(), timestamp],
        )? != 1
        {
            return Err(StoreError::Invalid("App 不存在".into()));
        }
        self.publish_changes();
        Ok(())
    }
    pub fn backups(&self, id: &AppId) -> Result<Vec<BackupLink>, StoreError> {
        let mut stmt=self.db.prepare("SELECT device_id,backup_id,title,metadata FROM app_backups WHERE app_id=?1 ORDER BY device_id,backup_id")?;
        let mut rows = stmt.query([id.as_str()])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(BackupLink {
                app_id: id.clone(),
                device_id: ConnectionId(
                    uuid::Uuid::parse_str(&row.get::<_, String>(0)?)
                        .map_err(|_| StoreError::Invalid("设备主键无效".into()))?,
                ),
                backup_id: row.get(1)?,
                title: row.get(2)?,
                metadata: row.get(3)?,
            });
        }
        Ok(items)
    }
    /// Atomically reconcile a successful, complete App backup list from one phone.
    /// Keeps user tags/notes and business metadata when the same IDFV is seen again.
    pub fn sync_backups(
        &mut self,
        device: ConnectionId,
        bundle: &str,
        result: &Value,
    ) -> Result<SyncResult, StoreError> {
        self.sync_backups_inner(device, bundle, result, None)
    }
    /// Explicitly re-import just the selected phone snapshot. Background sync
    /// continues to respect all other local deletion/dismissal records.
    pub fn reimport_backup(
        &mut self,
        device: ConnectionId,
        bundle: &str,
        result: &Value,
        id: &AppId,
        backup: &str,
    ) -> Result<SyncResult, StoreError> {
        if backup != format!("snapshot:{}", id.as_str())
            || !result["backups"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["kind"] == "snapshot"
                        && row["backup_id"].as_str() == Some(backup)
                        && row["idfv"]
                            .as_str()
                            .and_then(|v| AppId::from_idfv(v).ok())
                            .as_ref()
                            == Some(id)
                })
            })
        {
            return Err(StoreError::Invalid(
                "所选备份不在当前手机列表中，请先刷新备份列表".into(),
            ));
        }
        self.sync_backups_inner(device, bundle, result, Some(id))
    }
    fn sync_backups_inner(
        &mut self,
        device: ConnectionId,
        bundle: &str,
        result: &Value,
        reimport: Option<&AppId>,
    ) -> Result<SyncResult, StoreError> {
        if result["bundle_id"].as_str() != Some(bundle) || bundle.is_empty() {
            return Err(StoreError::Invalid("备份回复与 App 不匹配".into()));
        }
        let rows = result["backups"]
            .as_array()
            .ok_or_else(|| StoreError::Invalid("备份列表缺失".into()))?;
        // Compare before reserving SQLite's writer. Identical directory replies
        // do not update timestamps, rebuild links, or publish invalidations.
        if reimport.is_none() && self.phone_state(device,bundle)?.as_ref()
            .is_some_and(|cached|same_catalogue(cached,result)) {
            return catalogue_report(&self.db,device,bundle,rows);
        }
        let mut creation_dates=std::collections::HashMap::<String,i64>::new();
        for row in rows {
            if row["kind"]=="snapshot" {
                if let (Some(id),Some(date))=(row["idfv"].as_str().and_then(|v|AppId::from_idfv(v).ok()),backup_date(row)) {
                    creation_dates.entry(id.as_str().to_owned()).and_modify(|old|*old=(*old).min(date)).or_insert(date);
                }
            }
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let cached: Option<String> = tx.query_row("SELECT result FROM phone_app_state WHERE device_id=?1 AND bundle_id=?2",
            params![device.to_string(),bundle], |r|r.get(0)).optional()?;
        if reimport.is_none() && cached.as_ref().and_then(|raw|serde_json::from_str::<Value>(raw).ok())
            .is_some_and(|cached|same_catalogue(&cached,result)) {
            return catalogue_report(&tx,device,bundle,rows);
        }
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM devices WHERE id=?1)",
            [device.to_string()],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(StoreError::UnknownConnection);
        }
        if let Some(id) = reimport {
            tx.execute("DELETE FROM app_dismissed WHERE id=?1", [id.as_str()])?;
        }
        tx.execute("INSERT INTO phone_app_state VALUES(?1,?2,?3,?4) ON CONFLICT(device_id,bundle_id) DO UPDATE SET result=excluded.result,updated_at=excluded.updated_at WHERE phone_app_state.result<>excluded.result",params![device.to_string(),bundle,serde_json::to_string(result)?,now()])?;
        let ids: Vec<_> = rows.iter().filter_map(|row| row["idfv"].as_str().and_then(|id| AppId::from_idfv(id).ok()))
            .map(|id| id.as_str().to_owned()).collect();
        // One indexed batch lookup, never a state/auth/proxy query per shop.
        let mut known = tx.prepare("SELECT j.value,a.bundle_id,d.id IS NOT NULL FROM json_each(?1) j LEFT JOIN app_instances a ON a.id=j.value LEFT JOIN app_dismissed d ON d.id=j.value")?
            .query_map([serde_json::to_string(&ids)?], |r| Ok((r.get::<_,String>(0)?,(r.get::<_,Option<String>>(1)?,r.get::<_,bool>(2)?))))?
            .collect::<Result<std::collections::HashMap<_,_>,_>>()?;
        let existing = tx.prepare("SELECT b.app_id,b.backup_id,b.title,b.metadata FROM app_backups b JOIN app_instances a ON a.id=b.app_id WHERE b.device_id=?1 AND a.bundle_id=?2")?
            .query_map(params![device.to_string(),bundle], |r|Ok(((r.get::<_,String>(0)?,r.get::<_,String>(1)?),(r.get::<_,String>(2)?,r.get::<_,String>(3)?))))?
            .collect::<Result<std::collections::HashMap<_,_>,_>>()?;
        let mut desired=std::collections::HashSet::new();
        let mut report = SyncResult::default();
        for row in rows {
            let kind = row["kind"]
                .as_str()
                .ok_or_else(|| StoreError::Invalid("备份类型缺失".into()))?;
            if kind == "baseline" {
                report.baselines += 1;
                continue;
            }
            if kind != "snapshot" {
                return Err(StoreError::Invalid("未知备份类型".into()));
            }
            let backup = row["backup_id"]
                .as_str()
                .filter(|v| v.starts_with("snapshot:") && v.len() > 9)
                .ok_or_else(|| StoreError::Invalid("备份标识无效".into()))?;
            let id = match row["idfv"].as_str().map(AppId::from_idfv).transpose() {
                Ok(Some(id)) => id,
                _ => {
                    report.missing_idfv += 1;
                    continue;
                }
            };
            let (old, dismissed) = known.get(id.as_str()).cloned().unwrap_or_default();
            if dismissed {
                continue;
            }
            if old.as_deref().is_some_and(|v| v != bundle) {
                return Err(StoreError::Invalid(
                    "同一 IDFV 对应不同 App，无法合并".into(),
                ));
            }
            let title = row["display_name"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(backup);
            if old.is_none() {
                let synced_at=now();
                let created_at=creation_dates.get(id.as_str()).copied().unwrap_or(synced_at);
                tx.execute("INSERT INTO app_instances(id,bundle_id,title,note,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6)",params![id.as_str(),bundle,title,row["note"].as_str().unwrap_or(""),created_at,synced_at])?;
                report.created += 1;
                report.changed = true;
                known.insert(id.as_str().to_owned(), (Some(bundle.to_owned()), false));
            }
            let key = (id.as_str().to_owned(),backup.to_owned());
            let metadata = serde_json::to_string(row)?;
            if existing.get(&key).is_none_or(|(saved_title,saved_metadata)| saved_title != title || *saved_metadata != metadata) {
                if !existing.contains_key(&key) {
                    report.changed |= tx.execute("INSERT OR IGNORE INTO app_devices VALUES(?1,?2)", params![id.as_str(), device.to_string()])? > 0;
                }
                report.changed |= tx.execute("INSERT INTO app_backups VALUES(?1,?2,?3,?4,?5) ON CONFLICT(app_id,device_id,backup_id) DO UPDATE SET title=excluded.title,metadata=excluded.metadata WHERE app_backups.title<>excluded.title OR app_backups.metadata<>excluded.metadata",params![id.as_str(),device.to_string(),backup,title,metadata])? > 0;
            }
            desired.insert(key);
            report.linked += 1;
        }
        for ((app,backup),_) in existing {
            if !desired.contains(&(app.clone(),backup.clone())) {
                self.changes.deleting_app_rows(&tx,"app_backups",&app)?;
                report.changed |= tx.execute("DELETE FROM app_backups WHERE app_id=?1 AND device_id=?2 AND backup_id=?3",params![app,device.to_string(),backup])? > 0;
            }
        }
        report.changed |= tx.execute("DELETE FROM app_devices WHERE device_id=?1 AND app_id IN(SELECT id FROM app_instances WHERE bundle_id=?2) AND NOT EXISTS(SELECT 1 FROM app_backups b WHERE b.app_id=app_devices.app_id AND b.device_id=app_devices.device_id)",params![device.to_string(),bundle])? > 0;
        tx.commit()?;
        self.publish_changes();
        Ok(report)
    }
    pub fn phone_state(
        &self,
        device: ConnectionId,
        bundle: &str,
    ) -> Result<Option<Value>, StoreError> {
        let value: Option<String> = self
            .db
            .query_row(
                "SELECT result FROM phone_app_state WHERE device_id=?1 AND bundle_id=?2",
                params![device.to_string(), bundle],
                |r| r.get(0),
            )
            .optional()?;
        value
            .map(|v| serde_json::from_str(&v))
            .transpose()
            .map_err(Into::into)
    }
}
fn same_catalogue(left:&Value,right:&Value)->bool {
    fn normalized(value:&Value)->Value {
        let mut value=value.clone();
        if let Some(rows)=value.get_mut("backups").and_then(Value::as_array_mut) {
            rows.sort_by_cached_key(|row|row.to_string());
        }
        value
    }
    normalized(left)==normalized(right)
}
fn catalogue_report(db:&Connection,device:ConnectionId,bundle:&str,rows:&[Value])->Result<SyncResult,StoreError> {
    let linked=db.query_row("SELECT count(*) FROM app_backups b JOIN app_instances a ON a.id=b.app_id WHERE b.device_id=?1 AND a.bundle_id=?2",params![device.to_string(),bundle],|r|r.get::<_,i64>(0))? as usize;
    Ok(SyncResult { linked,
        baselines:rows.iter().filter(|row|row["kind"]=="baseline").count(),
        missing_idfv:rows.iter().filter(|row|row["kind"]=="snapshot" && row["idfv"].as_str().and_then(|id|AppId::from_idfv(id).ok()).is_none()).count(),
        ..Default::default()
    })
}
fn read(row: &rusqlite::Row<'_>) -> Result<AppInstance, StoreError> {
    Ok(AppInstance {
        id: AppId::from_idfv(&row.get::<_, String>(0)?)?,
        bundle_id: row.get(1)?,
        title: row.get(2)?,
        identity_key: row.get(3)?,
        tags: serde_json::from_str(&row.get::<_, String>(4)?)?,
        note: row.get(5)?,
        metadata: row.get(6)?,
        favorite: row.get(7)?,
        pinned: row.get(8)?,
        archived: row.get(9)?,
        position: row.get(10)?,
        group_name: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        last_used_at: row.get(14)?,
        revision: row.get(15)?,
    })
}
