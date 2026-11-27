//! Small, bounded business tools. No agent scheduler or consumption state.
mod batch;
mod journal;
mod query;
mod writes;
pub use batch::query_refreshed;
pub(crate) use journal::{confirm_send, initialize, record_conversation};
pub use query::{ListOptions, query};
use rv_core::{
    StoreError, StorePaths,
    workspace::{AppId, WorkspaceStore},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use writes::{WriteInput, mutate, operation, synchronize};

#[derive(Debug, Serialize)]
pub struct ToolError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub next_action: &'static str,
    #[serde(skip)]
    pub exit: u8,
}
impl ToolError {
    pub fn new(code: &'static str, message: impl Into<String>, exit: u8) -> Self {
        Self {
            code,
            message: message.into(),
            operation_id: None,
            next_action: "none",
            exit,
        }
    }
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new("invalid_argument", message, 2)
    }
    pub fn envelope(&self) -> Value {
        json!({"ok":false,"error":self})
    }
}
impl From<StoreError> for ToolError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Conflict => Self::new("state_changed", "对象已改变，请重新查询", 5),
            StoreError::Database(rusqlite::Error::QueryReturnedNoRows) => {
                Self::new("not_found", "对象不存在或不属于指定店铺", 3)
            }
            StoreError::Invalid(_) | StoreError::Credential(_) => Self::new(
                "precondition_failed",
                "业务前置检查未通过，请检查凭据和当前对象权限",
                4,
            ),
            // Database and credential errors may contain private material. Never
            // forward arbitrary legacy strings through a tool response.
            _ => Self::new("storage_error", "无法读取或保存本地业务数据", 8),
        }
    }
}
pub type Result<T> = std::result::Result<T, ToolError>;
pub fn success(data: Value, mut meta: Value) -> Value {
    if let Some(fields) = meta.as_object_mut() {
        fields.retain(|key, value| {
            !value.is_null()
                && !(key == "source" && value == "local")
                && !(key == "has_more" && value == false)
        });
    }
    let mut result = json!({"ok":true,"data":data});
    if meta.as_object().is_some_and(|fields| !fields.is_empty()) {
        result["meta"] = meta;
    }
    result
}
fn app(value: &str) -> Result<AppId> {
    AppId::from_idfv(value).map_err(|_| ToolError::usage("shop 必须为有效 IDFV"))
}
fn store(paths: &StorePaths) -> Result<WorkspaceStore> {
    if !paths.database.is_file() {
        return Err(ToolError::new(
            "workspace_unavailable",
            "找不到 RV 工作区，请指定已有数据目录",
            8,
        ));
    }
    let mut store = WorkspaceStore::open(paths)?;
    let initialized=store.business_read(|db|db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='agent_list_revision')",[],|r|r.get::<_,bool>(0)).map_err(Into::into))?;
    if !initialized {
        store.business_transaction(crate::chat::tool_schema)?;
    }
    Ok(store)
}
fn owned(
    db: &rusqlite::Connection,
    id: &AppId,
    chat: &str,
) -> std::result::Result<crate::chat::Conversation, StoreError> {
    let raw:String=db.query_row("SELECT c.data FROM chat_conversations c JOIN app_instances a ON a.id=c.app_id WHERE c.id=?1 AND c.app_id=?2 AND a.archived=0 AND a.bundle_id='lt.manodrabuziai.fr' AND NOT EXISTS(SELECT 1 FROM app_token_sources s WHERE s.app_id=a.id)",rusqlite::params![chat,id.as_str()],|r|r.get(0))?;
    Ok(serde_json::from_str(&raw)?)
}
pub(crate) fn preview(text: &str, limit: usize) -> (String, bool) {
    let value: String = text.chars().take(limit).collect();
    let truncated = value.len() < text.len();
    (value, truncated)
}
pub(crate) fn message_view(
    message: &crate::chat::Message,
    c: &crate::chat::Conversation,
    action: Option<&str>,
    full: bool,
) -> Value {
    let mut message = message.clone();
    if let Some(action) = action {
        message.payload["_rv_offer_action_status"] = json!(action);
    }
    let (body, truncated) = preview(&message.body, if full { 16384 } else { 280 });
    let offer=crate::chat::offer_details(&message,c).map(|o| {
        let e=&message.payload["data"]["entity"];
        json!({"amount":e["price"]["amount"].as_str(),"currency":e["price"]["currency_code"].as_str().or(e["currency"].as_str()),
            "state":match o.state {crate::chat::OfferState::Pending=>"pending",crate::chat::OfferState::Accepted=>"accepted",crate::chat::OfferState::Rejected=>"rejected",crate::chat::OfferState::Other=>"other"},
            "current":e["current"].as_bool(),"direction":if o.is_seller_offer {"seller"}else{"buyer"},
            "actions":o.actions.iter().filter_map(|a|match a {crate::chat::OfferAction::Accept=>Some("accept"),crate::chat::OfferAction::Reject=>Some("reject"),crate::chat::OfferAction::Counter=>Some("counter"),_=>None}).collect::<Vec<_>>(),
            "action_state":action})
    });
    json!({"id":message.id,"chat_id":c.id,"kind":message.kind,"direction":if message.outgoing{"outgoing"}else{"incoming"},"created_at":message.created_at,
        "body":body,"body_truncated":truncated,"attachment_count":message.images.len(),"offer":offer})
}

#[derive(Clone, Serialize, Deserialize)]
struct Cursor {
    version: u8,
    epoch: String,
    scope: String,
    kind: String,
    after: i64,
    upper: i64,
    anchor: String,
    offset: usize,
    limit: usize,
}
// The client sees only a stable 34-character handle. The validated snapshot stays local.
fn encode(
    db: &rusqlite::Connection,
    cursor: &Cursor,
    pending: &mut Vec<(String, String)>,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let payload = serde_json::to_string(cursor).map_err(|_| ToolError::usage("无法编码游标"))?;
    let hash = Sha256::digest(payload.as_bytes());
    let key = format!(
        "c_{}",
        uuid::Uuid::from_bytes(hash[..16].try_into().unwrap()).simple()
    );
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_cursors WHERE id=?1)",
            [&key],
            |r| r.get(0),
        )
        .map_err(StoreError::from)?;
    if !exists {
        pending.push((key.clone(), payload));
    }
    Ok(key)
}
fn decode(
    db: &rusqlite::Connection,
    raw: &str,
    epoch: &str,
    scope: &str,
    kind: &str,
) -> Result<Cursor> {
    use rusqlite::OptionalExtension;
    let bad = || ToolError::usage("游标无效、已失效或不属于本次查询");
    if raw.len() != 34 || !raw.starts_with("c_") || !raw[2..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(bad());
    }
    let payload: String = db
        .query_row(
            "SELECT payload FROM agent_cursors WHERE id=?1",
            [raw],
            |r| r.get(0),
        )
        .optional()
        .map_err(StoreError::from)?
        .ok_or_else(bad)?;
    let c: Cursor = serde_json::from_str(&payload).map_err(|_| bad())?;
    if c.version != 1
        || c.epoch != epoch
        || c.scope != scope
        || c.kind != kind
        || c.after < 0
        || c.upper < c.after
        || c.limit == 0
        || c.limit > 100
    {
        return Err(bad());
    }
    Ok(c)
}

#[cfg(test)]
mod tests;
