use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use rv_core::{StoreError, StorePaths, workspace::*};
use uuid::Uuid;
pub(crate) fn schema(db: &Connection) -> Result<(), StoreError> {
    let old: Option<String> = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='chat_outbox'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let upgrade = old.as_ref().is_some_and(|sql| !sql.contains("'pending'"));
    if upgrade {
        db.execute_batch("DROP INDEX IF EXISTS chat_one_pending_send; ALTER TABLE chat_outbox RENAME TO chat_outbox_previous;")?;
    }
    db.execute_batch(include_str!("schema.sql"))?;
    if upgrade {
        db.execute_batch("INSERT INTO chat_outbox(id,conversation_id,body,created_at,status,remote_id,prepared_body,available_at,updated_at) SELECT id,conversation_id,body,created_at,CASE WHEN status='sending' THEN 'unknown' ELSE status END,remote_id,body,created_at,created_at FROM chat_outbox_previous; DROP TABLE chat_outbox_previous;")?;
    }
    db.execute(
        "UPDATE chat_schema SET version=2 WHERE singleton=1 AND version=1",
        [],
    )?;
    let version: i64 = db.query_row(
        "SELECT version FROM chat_schema WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    if version==2 || version==3 {
        migrate_legacy_display(db)?;
        db.execute("UPDATE chat_schema SET version=4 WHERE singleton=1",[])?;
    }
    if (2..=4).contains(&version) {
        migrate_entity_ids(db)?;
        db.execute("UPDATE chat_schema SET version=5 WHERE singleton=1",[])?;
    }
    if (2..=5).contains(&version) {
        super::customers::migrate_profile_snapshots(db)?;
        db.execute("UPDATE chat_schema SET version=6 WHERE singleton=1",[])?;
    }
    if (2..=6).contains(&version) {
        super::reads::migrate(db)?;
        db.execute("UPDATE chat_schema SET version=7 WHERE singleton=1",[])?;
    }
    if (2..=7).contains(&version) {
        for (name,sql) in [("decision_id","ALTER TABLE chat_offer_actions ADD COLUMN decision_id TEXT"),("origin","ALTER TABLE chat_offer_actions ADD COLUMN origin TEXT NOT NULL DEFAULT 'manual'")] {
            let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('chat_offer_actions') WHERE name=?1)",[name],|r|r.get(0))?;
            if !exists {db.execute_batch(sql)?;}
        }
        db.execute("UPDATE chat_schema SET version=8 WHERE singleton=1",[])?;
    }
    if (2..=8).contains(&version) {
        super::offer_rules::migrate_global(db)?;
        db.execute("UPDATE chat_schema SET version=9 WHERE singleton=1",[])?;
    }
    if !(2..=9).contains(&version) {
        return Err(StoreError::Invalid("聊天数据版本不受支持".into()));
    }
    crate::agent::initialize(db)?;
    Ok(())
}
fn migrate_legacy_display(db:&Connection)->Result<(),StoreError> {
    let mut query=db.prepare("SELECT data FROM chat_messages WHERE json_extract(data,'$.kind')='legacy_action'")?;
    let rows=query.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;drop(query);
    for data in rows {
        let mut message:Message=serde_json::from_str(&data)?;
        message.body=super::vinted::text(&message.payload);
        db.execute("UPDATE chat_messages SET body=?2,data=?3 WHERE id=?1",params![message.id,message.body,serde_json::to_string(&message)?])?;
    }
    // Repair cached previews using actual messages already stored locally.
    let mut query=db.prepare("SELECT c.id,m.body FROM chat_conversations c JOIN chat_messages m ON m.id=(SELECT id FROM chat_messages WHERE conversation_id=c.id AND created_at>=c.updated_at AND json_extract(data,'$.kind')!='legacy_action' AND body!='' ORDER BY created_at DESC,id DESC LIMIT 1)")?;
    let rows=query.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?;drop(query);
    for (id,body) in rows {
        db.execute("UPDATE chat_conversations SET preview=?2,data=json_set(data,'$.preview',?2) WHERE id=?1",params![id,body])?;
    }
    Ok(())
}
// Gateway wrapper UUIDs change on each fetch; all entity IDs share one resolver.
// Preserve local identity and prefer the latest saved conversation snapshot.
fn migrate_entity_ids(db: &Connection) -> Result<(), StoreError> {
    let mut query = db.prepare("SELECT conversation_id,data FROM chat_messages ORDER BY rowid")?;
    let rows = query.query_map([], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?
        .collect::<Result<Vec<_>,_>>()?;
    drop(query);
    let mut groups = std::collections::BTreeMap::<(String,String),Vec<Message>>::new();
    for (conversation, data) in rows {
        let message: Message = serde_json::from_str(&data)?;
        let Ok(Some(remote)) = super::identity::entity_id(&message.payload) else { continue; };
        groups.entry((conversation,remote)).or_default().push(message);
    }
    for ((conversation, remote), messages) in groups {
        let snapshot: String = db.query_row("SELECT data FROM chat_conversations WHERE id=?1",[&conversation],|r|r.get(0))?;
        let snapshot: Conversation = serde_json::from_str(&snapshot)?;
        // Prefer the wrapper referenced by the latest saved server snapshot.
        // rowid alone cannot identify a wrapper updated by an older UPSERT.
        let latest_wrapper = snapshot.payload["messages"].as_array().into_iter().flatten()
            .find(|m| super::identity::entity_id(m).ok().flatten().as_deref() == Some(remote.as_str()))
            .and_then(|m| m["id"].as_str());
        let mut keep = latest_wrapper.and_then(|id| messages.iter().find(|m|m.payload["id"].as_str()==Some(id)))
            .or_else(||messages.iter().find(|m|m.remote_id.as_deref()==Some(remote.as_str())))
            .unwrap_or_else(||messages.last().unwrap()).clone();
        if keep.translation.is_none() {
            keep.translation = messages.iter().rev().find(|m| m.body == keep.body && m.translation.is_some()).and_then(|m|m.translation.clone());
        }
        let mut local_id = messages[0].id.clone();
        // Reconcile historical sends by their remote identity, even if their
        // local outbox ID never appeared in chat_messages.
        for message in &messages {
            if let Some(old_remote) = &message.remote_id {
                db.execute("UPDATE chat_outbox SET remote_id=?3 WHERE conversation_id=?1 AND remote_id=?2",params![conversation,old_remote,remote])?;
            }
        }
        let outgoing: Option<String> = db.query_row("SELECT id FROM chat_outbox WHERE conversation_id=?1 AND remote_id=?2 ORDER BY rowid LIMIT 1",params![conversation,remote],|r|r.get(0)).optional()?;
        if let Some(id) = outgoing { local_id = id; }
        preserve_outbox_translation(db,&conversation,&remote,&mut keep)?;
        for message in &messages {
            db.execute("DELETE FROM chat_messages WHERE id=?1",[&message.id])?;
        }
        keep.id = local_id;
        keep.remote_id = Some(remote.clone());
        if super::vinted::is_offer(&keep.kind) {
            keep.body = super::vinted::text(&keep.payload);
            keep.translation = None;
        }
        db.execute("INSERT INTO chat_messages(id,conversation_id,remote_id,created_at,body,data) VALUES(?1,?2,?3,?4,?5,?6)",
            params![keep.id,conversation,remote,keep.created_at,keep.body,serde_json::to_string(&keep)?])?;
        db.execute("DELETE FROM chat_outbox WHERE conversation_id=?1 AND remote_id=?2",params![conversation,remote])?;
        // Older records lack per-row fetch timestamps; force a fresh detail
        // reconciliation rather than treating their cached state as current.
        db.execute("DELETE FROM chat_detail_sync WHERE conversation_id=?1",[&conversation])?;
    }

    Ok(())
}
pub fn accounts(paths: &StorePaths) -> Result<Vec<ChatAccount>, String> {
    read_accounts(paths,None)
}
pub fn accounts_for_apps(paths: &StorePaths, ids: &[AppId]) -> Result<Vec<ChatAccount>, String> {
    read_accounts(paths,Some(ids))
}
fn read_accounts(paths: &StorePaths, ids: Option<&[AppId]>) -> Result<Vec<ChatAccount>, String> {
    let store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    let apps=(if let Some(ids)=ids { store.rv_managed_apps_for(ids) } else { store.rv_managed_apps() })
        .map_err(|e|e.to_string())?.into_iter().filter(|app|strategy(&app.bundle_id).is_some()).collect::<Vec<_>>();
    let mut products=crate::data::read_previews(&store,&apps)?;
    // Native Avatar uses contain: prepare a square thumbnail off the UI thread
    // so portrait product sources have the same bounds as its circular mask.
    for product in products.values_mut() {
        product.visual.image_path=product.visual.image_url.as_deref()
            .and_then(|url|crate::assets::cached_avatar(paths,url));
    }
    apps.into_iter()
        .map(|app| {
            let has_auth = store.auth(&app.id).map_err(|e| e.to_string())?.is_some_and(|auth| !auth.access_token_rejected());
            let metadata: Value = serde_json::from_str(&app.metadata).unwrap_or_default();
            let profile = crate::shop::ShopProfile::from_app(&app);
            let title = profile
                .as_ref()
                .and_then(|p| p.login.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Vinted".into());
            let avatar = profile
                .as_ref()
                .and_then(|p| p.avatar_url.as_deref())
                .and_then(|url| {
                    let mut image = ChatImage::from_url(Some(url))?;
                    image.path = crate::assets::cached_avatar(paths, url);
                    Some(image)
                });
            let can_send = has_auth;
            Ok(ChatAccount {
                product: products.remove(&app.id).filter(|product|product.payload["_rv_deleted"]!=true),
                id: app.id,
                title,
                avatar,
                unread: metadata["unread_count"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok()),
                notification_unread: metadata["notification_unread_count"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok()),
                can_send,
                bundle: app.bundle_id,
                has_auth,
                session_status: metadata["session_status"]
                    .as_str()
                    .unwrap_or("尚未检测")
                    .into(),
                market: profile
                    .as_ref()
                    .and_then(|p| p.country_code.clone())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

pub fn conversations(paths: &StorePaths) -> Result<Vec<Conversation>, String> {
    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    store.business_transaction(|db| { schema(db)?; read_conversations(db,None) }).map_err(|e|e.to_string())
}
/// UI loads only the allowed shops and does not reserve the writer for SELECT.
pub fn conversations_for_apps(paths:&StorePaths,apps:&[AppId])->Result<Vec<Conversation>,String> {
    if apps.is_empty() { return Ok(vec![]); }
    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    let version=store.business_read(|db| {
        let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='chat_schema')",[],|r|r.get(0))?;
        if exists { Ok(Some(db.query_row("SELECT version FROM chat_schema WHERE singleton=1",[],|r|r.get::<_,i64>(0))?)) } else { Ok(None) }
    }).map_err(|e|e.to_string())?;
    let Some(version)=version else { return Ok(vec![]); };
    if version!=9 { store.business_transaction(schema).map_err(|e|e.to_string())?; }
    let ids=serde_json::to_string(&apps.iter().map(AppId::as_str).collect::<Vec<_>>()).map_err(|e|e.to_string())?;
    store.business_read(|db|read_conversations(db,Some(&ids))).map_err(|e|e.to_string())
}
fn read_conversations(db:&Connection,ids:Option<&str>)->Result<Vec<Conversation>,StoreError> {
        let mut statement = db.prepare("SELECT c.id,c.app_id,c.remote_id,c.title,c.preview,c.updated_at,c.unread,c.allow_reply,c.data,a.title,a.bundle_id FROM chat_conversations c JOIN app_instances a ON a.id=c.app_id WHERE a.archived=0 AND (?1 IS NULL OR (c.app_id IN(SELECT value FROM json_each(?1)) AND NOT EXISTS(SELECT 1 FROM app_token_sources source WHERE source.app_id=c.app_id))) ORDER BY c.updated_at DESC,c.id")?;
        let mut rows = statement.query([ids])?; let mut output = Vec::new();
        while let Some(row) = rows.next()? {
            let mut c: Conversation = serde_json::from_str(&row.get::<_,String>(8)?)?;
            c.id=row.get(0)?; c.app_id=AppId::from_idfv(&row.get::<_,String>(1)?)?; c.remote_id=row.get(2)?; c.title=row.get(3)?; c.preview=row.get(4)?; c.updated_at=row.get(5)?; c.unread=row.get(6)?; c.allow_reply=row.get(7)?; c.account=row.get(9)?; c.bundle=row.get(10)?; output.push(c);
        }
        Ok(output)
}
pub(crate) fn persist_conversations(
    db: &Connection,
    app: &AppId,
    rows: &[Conversation],
    detail: bool,
) -> Result<(), StoreError> {
    schema(db)?;
    let metadata:String=db.query_row("SELECT metadata FROM app_instances WHERE id=?1",[app.as_str()],|r|r.get(0))?;
    let metadata:Value=serde_json::from_str(&metadata).unwrap_or_default();
    let own=metadata["user_id"].as_str().map(str::to_owned).or_else(||metadata["user_id"].as_u64().map(|n|n.to_string()));
    for c in rows {
        if c.app_id != *app || c.remote_id.is_empty() {
            return Err(StoreError::Invalid("会话账号归属无效".into()));
        }
        let existing: Option<(String,String,bool,i64)> = db.query_row("SELECT id,data,allow_reply,updated_at FROM chat_conversations WHERE app_id=?1 AND remote_id=?2",params![app.as_str(),c.remote_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let mut data = c.clone();
        if let Some((id, old, allow_reply, _)) = &existing {
            data.id = id.clone();
            if !detail {
                let old: Conversation = serde_json::from_str(old)?;
                if data.allow_reply.is_none() {
                    data.allow_reply = Some(*allow_reply);
                }
                data.items = old.items;
            }
        } else {
            data.id = Uuid::new_v4().to_string();
        }
        // Old history pages must not regress the inbox's latest message or unread state.
        if detail
            && existing
                .as_ref()
                .is_some_and(|(_, _, _, updated)| *updated > data.updated_at)
        {
            let old: Conversation = serde_json::from_str(&existing.as_ref().unwrap().1)?;
            data.updated_at = old.updated_at;
            data.preview = old.preview;
            data.unread = old.unread;
        }
        if detail {
            if let Some((_,raw,_,updated))=&existing {
                let old:Conversation=serde_json::from_str(raw)?;
                let mut progress=super::reads::progress_ids(&old.payload,own.as_deref());
                let current=super::reads::progress_ids(&data.payload,own.as_deref());
                if *updated>c.updated_at || (*updated==c.updated_at && old.unread && !progress.is_subset(&current)) {
                    progress.extend(current);
                    data.payload["_rv_read_progress"]=serde_json::to_value(progress)?;
                    data.unread=old.unread;
                }
            }
        }
        let locally_read=super::reads::covered(db,&data.id,&data.payload,own.as_deref())?;
        if locally_read {data.unread=false;}
        db.execute("INSERT INTO chat_conversations(id,app_id,remote_id,title,preview,updated_at,unread,allow_reply,detail_loaded,data) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(app_id,remote_id) DO UPDATE SET title=excluded.title,preview=excluded.preview,updated_at=excluded.updated_at,unread=excluded.unread,allow_reply=excluded.allow_reply,detail_loaded=MAX(chat_conversations.detail_loaded,excluded.detail_loaded),data=excluded.data",params![data.id,app.as_str(),data.remote_id,data.title,data.preview,data.updated_at,data.unread,data.allow_reply.unwrap_or(false),detail,data.to_string()])?;
        if !detail {crate::agent::record_conversation(db,&data.id)?;}
    }
    Ok(())
}
trait JsonText {
    fn to_string(&self) -> String;
}
impl JsonText for Conversation {
    fn to_string(&self) -> String {
        serde_json::to_string(self).expect("conversation serialization")
    }
}
pub(super) fn key(db: &Connection, app: &AppId, remote: &str) -> Result<String, StoreError> {
    Ok(db.query_row(
        "SELECT id FROM chat_conversations WHERE app_id=?1 AND remote_id=?2",
        params![app.as_str(), remote],
        |r| r.get(0),
    )?)
}
pub(crate) fn persist_detail(
    db: &Connection,
    app: &AppId,
    batch: &DetailBatch,
) -> Result<(), StoreError> {
    persist_conversations(db, app, std::slice::from_ref(&batch.conversation), true)?;
    let conversation = key(db, app, &batch.conversation.remote_id)?;
    // Gateway action/status display items have no stable business entity ID.
    // Replace stale wrappers only after all pages have been fetched successfully.
    if batch.next.is_none() {
        let current:std::collections::HashSet<_>=batch.messages.iter().filter(|m|matches!(m.kind.as_str(),"legacy_action"|"legacy_status")).filter_map(|m|m.remote_id.as_deref()).collect();
        let mut query=db.prepare("SELECT id,remote_id FROM chat_messages WHERE conversation_id=?1 AND json_extract(data,'$.kind') IN ('legacy_action','legacy_status')")?;
        let old=query.query_map([&conversation],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?;
        drop(query);
        for (id,remote) in old {if !current.contains(remote.as_str()){db.execute("DELETE FROM chat_messages WHERE id=?1",[id])?;}}
    }
    for m in &batch.messages {
        let canonical = super::identity::entity_id(&m.payload).map_err(StoreError::Invalid)?;
        let remote = canonical.as_deref().or(m.remote_id.as_deref())
            .ok_or_else(|| StoreError::Invalid("消息缺少平台 ID".into()))?;
        let id = db
            .query_row(
                "SELECT id FROM chat_messages WHERE conversation_id=?1 AND remote_id=?2",
                params![conversation, remote],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .or(db.query_row("SELECT id FROM chat_outbox WHERE conversation_id=?1 AND remote_id=?2",params![conversation,remote],|r|r.get::<_,String>(0)).optional()?)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut m = m.clone();
        m.id = id;
        m.remote_id = Some(remote.to_owned());
        // Server responses do not carry our local translation/original pair.
        if m.translation.is_none() {
            let previous: Option<String> = db
                .query_row("SELECT data FROM chat_messages WHERE id=?1", [&m.id], |r| {
                    r.get(0)
                })
                .optional()?;
            if let Some(previous) = previous {
                let previous: Message = serde_json::from_str(&previous)?;
                if previous.body == m.body {
                    m.translation = previous.translation;
                }
            }
        }
        preserve_outbox_translation(db,&conversation,remote,&mut m)?;
        db.execute("INSERT INTO chat_messages VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(conversation_id,remote_id) DO UPDATE SET created_at=excluded.created_at,body=excluded.body,data=excluded.data",params![m.id,conversation,remote,m.created_at,m.body,serde_json::to_string(&m)?])?;
        crate::agent::confirm_send(db,&conversation,remote)?;
        db.execute(
            "DELETE FROM chat_outbox WHERE conversation_id=?1 AND remote_id=?2",
            params![conversation, remote],
        )?;
    }
    super::offer_rules::observe(db, app, &conversation, batch)?;
    super::customers::persist(db, app, &conversation, &batch.participants)?;
    crate::agent::record_conversation(db,&conversation)?;
    db.execute("INSERT INTO chat_detail_sync(conversation_id,inbox_updated_at,fetched_at) VALUES(?1,?2,?3) ON CONFLICT(conversation_id) DO UPDATE SET inbox_updated_at=excluded.inbox_updated_at,fetched_at=excluded.fetched_at",params![conversation,batch.conversation.updated_at,super::service::now()])?;
    Ok(())
}
fn preserve_outbox_translation(db:&Connection,conversation:&str,remote:&str,message:&mut Message)->Result<(),StoreError> {
    let original:Option<(String,Option<String>,Option<String>,Option<String>)>=db.query_row("SELECT body,prepared_body,source_language,target_language FROM chat_outbox WHERE conversation_id=?1 AND remote_id=?2",params![conversation,remote],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    if let Some((original,Some(translated),source,Some(target)))=original {
        if original!=translated {
            message.translation=Some(super::translation::Translation{original,translated,source_language:source,target_language:target});
        }
    }
    Ok(())
}
pub fn thread(paths: &StorePaths, conversation: &str) -> Result<Thread, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db| {
        schema(db)?;
        let owner:String=db.query_row("SELECT app_id FROM chat_conversations WHERE id=?1",[conversation],|r|r.get(0))?;
        let mut query=db.prepare("SELECT m.data,a.status FROM chat_messages m LEFT JOIN chat_offer_actions a ON a.conversation_id=m.conversation_id AND a.remote_message_id=m.remote_id WHERE m.conversation_id=?1 ORDER BY m.created_at,m.id")?;
        let messages=query.query_map([conversation],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?)))?.map(|r| {
            let (data,action_status)=r?;
            let mut message: Message = serde_json::from_str(&data).map_err(StoreError::from)?;
            if let Some(status)=action_status {
                message.payload["_rv_offer_action_status"]=Value::String(status);
                if let Some(remote)=message.remote_id.as_deref() {
                    let app=rv_core::workspace::AppId::from_idfv(&owner)?;
                    message.payload["_rv_offer_action_recovering"]=Value::Bool(super::offers::recovery_active(paths,&app,conversation,remote));
                }
            }
            // Existing cached offers retain the original payload, so they can be
            // displayed without waiting for another successful network refresh.
            if super::vinted::is_offer(&message.kind) && !message.payload.is_null() {
                message.body = super::vinted::text(&message.payload);
            }
            Ok(message)
        }).collect::<Result<Vec<_>,StoreError>>()?;
        let mut query=db.prepare("SELECT q.id,q.body,q.created_at,q.status,q.remote_id,q.prepared_body,q.source_language,q.target_language,i.jpeg FROM chat_outbox q LEFT JOIN chat_outbox_images i ON i.outbox_id=q.id WHERE q.conversation_id=?1 ORDER BY q.created_at,q.rowid")?;
        let pending=query.query_map([conversation],|r| {
            let body:String=r.get(1)?;let prepared:Option<String>=r.get(5)?;let target:Option<String>=r.get(7)?;
            let translation=prepared.zip(target).filter(|(text,_)|*text!=body).map(|(translated,target_language)|super::translation::Translation {original:body.clone(),translated,source_language:r.get(6).ok().flatten(),target_language});
            let bytes:Option<Vec<u8>>=r.get(8)?;let is_image=bytes.is_some();
            let images=bytes.map(|bytes|vec![ChatImage{url:String::new(),path:None,bytes:Some(bytes)}]).unwrap_or_default();
            Ok(Message{id:r.get(0)?,remote_id:r.get(4)?,outgoing:true,sender_id:String::new(),created_at:r.get(2)?,kind:if is_image {"image"}else{"text"}.into(),body,status:r.get(3)?,images,translation,payload:Value::Null})
        })?.collect::<Result<_,_>>()?;
        Ok(Thread{messages,pending,customer:super::customers::for_conversation(db,conversation)?})
    }).map_err(|e|e.to_string())
}
pub fn save_draft(paths: &StorePaths, conversation: &str, body: &str) -> Result<(), String> {
    if body.len() > 65536 {
        return Err("草稿过长".into());
    }
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db| {schema(db)?;db.execute("INSERT INTO chat_drafts VALUES(?1,?2) ON CONFLICT(conversation_id) DO UPDATE SET body=excluded.body",params![conversation,body])?;Ok(())}).map_err(|e|e.to_string())
}
pub fn draft(paths: &StorePaths, conversation: &str) -> Result<String, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_transaction(|db| {
            schema(db)?;
            Ok(db
                .query_row(
                    "SELECT body FROM chat_drafts WHERE conversation_id=?1",
                    [conversation],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_default())
        })
        .map_err(|e| e.to_string())
}
pub(super) fn begin_send(
    db: &Connection,
    app: &AppId,
    remote: &str,
    text: &str,
) -> Result<String, StoreError> {
    schema(db)?;
    let conversation = key(db, app, remote)?;
    let allowed: bool = db.query_row(
        "SELECT allow_reply FROM chat_conversations WHERE id=?1",
        [&conversation],
        |r| r.get(0),
    )?;
    if !allowed {
        return Err(StoreError::Invalid("此会话不允许回复".into()));
    }
    // Crash recovery never resubmits; unresolved outcomes block another send.
    db.execute("UPDATE chat_outbox SET status='unknown' WHERE conversation_id=?1 AND status='sending' AND created_at<?2",params![conversation,super::service::now()-90])?;
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO chat_outbox(id,conversation_id,body,created_at,status,prepared_body,available_at,updated_at) VALUES(?1,?2,?3,?4,'sending',?3,?4,?4)",
        params![id, conversation, text, super::service::now()],
    )?;
    db.execute(
        "DELETE FROM chat_drafts WHERE conversation_id=?1",
        [&conversation],
    )?;
    Ok(id)
}
pub(crate) fn finish_send(
    db: &Connection,
    id: &str,
    status: &str,
    remote: Option<&str>,
) -> Result<(), StoreError> {
    if db.execute(
        "UPDATE chat_outbox SET status=?2,remote_id=?3 WHERE id=?1 AND status='sending'",
        params![id, status, remote],
    )? != 1
    {
        return Err(StoreError::Conflict);
    }
    // A thread sync may commit before the send receipt arrives. Reconcile by
    // the receipt ID in that order too, without matching message contents.
    if status=="submitted" {
        if let Some(remote)=remote {
            let existing:Option<(String,String,String)>=db.query_row("SELECT m.id,m.data,m.conversation_id FROM chat_messages m JOIN chat_outbox q ON q.conversation_id=m.conversation_id WHERE q.id=?1 AND m.remote_id=?2",params![id,remote],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            if let Some((previous,data,conversation))=existing {
                let mut message:Message=serde_json::from_str(&data)?;
                message.id=id.to_owned();
                preserve_outbox_translation(db,&conversation,remote,&mut message)?;
                db.execute("UPDATE chat_messages SET id=?2,data=?3 WHERE id=?1",params![previous,id,serde_json::to_string(&message)?])?;
                crate::agent::record_conversation(db,&conversation)?;
                crate::agent::confirm_send(db,&conversation,remote)?;
                db.execute("DELETE FROM chat_outbox WHERE id=?1",[id])?;
            }
        }
    }
    Ok(())
}
pub fn dismiss_pending(paths: &StorePaths, conversation: &str, id: &str) -> Result<(), String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_transaction(|db| {
            schema(db)?;
            db.execute(
                "DELETE FROM chat_outbox WHERE id=?1 AND conversation_id=?2 AND status!='sending'",
                params![id, conversation],
            )?;
            Ok(())
        })
        .map_err(|e| e.to_string())
}
