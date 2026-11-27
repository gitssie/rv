use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
pub(crate) fn initialize(db: &Connection) -> std::result::Result<(), StoreError> {
    let has_operation:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('chat_offer_actions') WHERE name='agent_operation_id')",[],|r|r.get(0))?;
    if !has_operation {
        db.execute_batch("ALTER TABLE chat_offer_actions ADD COLUMN agent_operation_id TEXT;")?;
    }
    db.execute_batch("CREATE TABLE IF NOT EXISTS agent_cursors(id TEXT PRIMARY KEY,payload TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS agent_tool_meta(singleton INTEGER PRIMARY KEY CHECK(singleton=1),epoch TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS agent_message_heads(chat_id TEXT NOT NULL REFERENCES chat_conversations(id) ON DELETE CASCADE,message_id TEXT NOT NULL,view TEXT NOT NULL,PRIMARY KEY(chat_id,message_id));
        CREATE TABLE IF NOT EXISTS agent_message_aliases(chat_id TEXT NOT NULL REFERENCES chat_conversations(id) ON DELETE CASCADE,alias TEXT NOT NULL,remote_key TEXT NOT NULL,PRIMARY KEY(chat_id,alias));
        CREATE TABLE IF NOT EXISTS agent_message_changes(seq INTEGER PRIMARY KEY AUTOINCREMENT,chat_id TEXT NOT NULL REFERENCES chat_conversations(id) ON DELETE CASCADE,message_key TEXT NOT NULL,view TEXT NOT NULL,chain_hash TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS agent_changes_chat ON agent_message_changes(chat_id,seq);
        CREATE INDEX IF NOT EXISTS agent_changes_message ON agent_message_changes(chat_id,message_key,seq);
        CREATE TABLE IF NOT EXISTS agent_operations(id TEXT PRIMARY KEY,app_id TEXT NOT NULL REFERENCES app_instances(id) ON DELETE CASCADE,request_id TEXT NOT NULL,command TEXT NOT NULL,args TEXT NOT NULL,chat_id TEXT NOT NULL,message_id TEXT,state TEXT NOT NULL,remote_id TEXT,created_at INTEGER NOT NULL,UNIQUE(app_id,request_id));")?;
    db.execute_batch("CREATE TRIGGER IF NOT EXISTS agent_offer_result AFTER UPDATE ON chat_offer_actions WHEN NEW.agent_operation_id IS NOT NULL BEGIN UPDATE agent_operations SET state=NEW.status WHERE id=NEW.agent_operation_id AND state<>'confirmed'; END;")?;
    db.execute_batch("CREATE TRIGGER IF NOT EXISTS agent_send_result AFTER UPDATE OF status ON chat_outbox BEGIN
        UPDATE agent_operations SET state=CASE NEW.status WHEN 'pending' THEN 'queued' WHEN 'sending' THEN 'running' WHEN 'cancelled' THEN CASE WHEN state='unknown' THEN 'unknown' ELSE 'failed' END ELSE NEW.status END WHERE id=NEW.id AND state<>'confirmed'; END;
        CREATE TRIGGER IF NOT EXISTS agent_send_removed BEFORE DELETE ON chat_outbox BEGIN
        UPDATE agent_operations SET state=CASE WHEN state='unknown' OR OLD.status IN ('sending','submitted','unknown') THEN 'unknown' ELSE 'failed' END WHERE id=OLD.id AND state<>'confirmed'; END;")?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS agent_list_revision(singleton INTEGER PRIMARY KEY CHECK(singleton=1),revision INTEGER NOT NULL); INSERT OR IGNORE INTO agent_list_revision VALUES(1,0);")?;
    for table in [
        "chat_messages",
        "chat_conversations",
        "app_instances",
        "app_auth",
        "app_states",
        "app_token_sources",
        "app_execution",
    ] {
        for event in ["INSERT", "UPDATE", "DELETE"] {
            db.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS agent_list_{table}_{event} AFTER {event} ON {table} BEGIN UPDATE agent_list_revision SET revision=revision+1 WHERE singleton=1; END;"))?;
        }
    }
    let fresh = db.execute(
        "INSERT OR IGNORE INTO agent_tool_meta VALUES(1,?1)",
        [uuid::Uuid::new_v4().to_string()],
    )? == 1;
    if fresh {
        let mut q = db.prepare("SELECT id FROM chat_conversations")?;
        let chats = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(q);
        for chat in chats {
            record_conversation(db, &chat)?;
        }
    }
    Ok(())
}
pub(crate) fn record_conversation(
    db: &Connection,
    chat: &str,
) -> std::result::Result<(), StoreError> {
    let raw: String = db.query_row(
        "SELECT data FROM chat_conversations WHERE id=?1",
        [chat],
        |r| r.get(0),
    )?;
    let c: crate::chat::Conversation = serde_json::from_str(&raw)?;
    let mut q=db.prepare("SELECT m.data,a.status FROM chat_messages m LEFT JOIN chat_offer_actions a ON a.conversation_id=m.conversation_id AND a.remote_message_id=m.remote_id WHERE m.conversation_id=?1 AND json_extract(m.data,'$.kind') NOT IN ('legacy_action','legacy_status')")?;
    let messages = q
        .query_map([chat], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(q);
    for (raw, action) in messages {
        let message: crate::chat::Message = serde_json::from_str(&raw)?;
        let identity = message
            .remote_id
            .as_deref()
            .ok_or_else(|| StoreError::Invalid("消息缺少业务身份".into()))?;
        let view_value = message_view(&message, &c, action.as_deref(), true);
        let view = view_value.to_string();
        let previous: Option<String> = db
            .query_row(
                "SELECT view FROM agent_message_heads WHERE chat_id=?1 AND message_id=?2",
                params![chat, identity],
                |r| r.get(0),
            )
            .optional()?;
        if previous.as_deref() == Some(&view) {
            continue;
        }
        // A send receipt may replace a provisional local ID with the outbox ID.
        // This is a reference rekey, not another platform message.
        if let Some(previous) = previous {
            let mut old: Value = serde_json::from_str(&previous)?;
            if old["id"].as_str() != Some(&message.id) {
                db.execute(
                    "INSERT OR IGNORE INTO agent_message_aliases VALUES(?1,?2,?3)",
                    params![chat, old["id"].as_str(), identity],
                )?;
            }
            old["id"] = json!(message.id);
            db.execute("UPDATE agent_message_changes SET view=json_set(view,'$.id',?3) WHERE chat_id=?1 AND message_key=?2",params![chat,identity,message.id])?;
            if old == view_value {
                db.execute(
                    "UPDATE agent_message_heads SET view=?3 WHERE chat_id=?1 AND message_id=?2",
                    params![chat, identity, view],
                )?;
                continue;
            }
        }
        db.execute("INSERT INTO agent_message_heads VALUES(?1,?2,?3) ON CONFLICT(chat_id,message_id) DO UPDATE SET view=excluded.view",params![chat,identity,view])?;
        let previous_hash:Option<String>=db.query_row("SELECT chain_hash FROM agent_message_changes WHERE chat_id=?1 ORDER BY seq DESC LIMIT 1",[chat],|r|r.get(0)).optional()?;
        let mut canonical = view_value;
        canonical.as_object_mut().unwrap().remove("id");
        let mut hash = Sha256::new();
        hash.update(previous_hash.unwrap_or_default().as_bytes());
        hash.update([0]);
        hash.update(identity.as_bytes());
        hash.update([0]);
        hash.update(canonical.to_string().as_bytes());
        let chain_hash = format!("{:x}", hash.finalize());
        db.execute(
            "INSERT INTO agent_message_changes(chat_id,message_key,view,chain_hash) VALUES(?1,?2,?3,?4)",
            params![chat, identity, view,chain_hash],
        )?;
    }
    Ok(())
}
pub(crate) fn confirm_send(
    db: &Connection,
    chat: &str,
    remote: &str,
) -> std::result::Result<(), StoreError> {
    db.execute("UPDATE agent_operations SET state='confirmed',remote_id=?2 WHERE chat_id=?1 AND command='messages.send' AND id IN (SELECT id FROM chat_outbox WHERE conversation_id=?1 AND remote_id=?2)",params![chat,remote])?;
    Ok(())
}
