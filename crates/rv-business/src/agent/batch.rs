//! Aggregate reads use the same shop admission and existing network synchronizers.
use super::*;
use std::{collections::HashMap, future::Future};

pub async fn query_refreshed(
    paths: &StorePaths,
    command: &str,
    shop: Option<&str>,
    chat: Option<&str>,
    options: &ListOptions,
) -> Result<Value> {
    refresh_with(paths, command, shop, chat, options, |shop, chat| {
        let paths = paths.clone();
        async move { synchronize(&paths, &shop, chat.as_deref()).await }
    })
    .await
}

type Signature = (i64, String, bool, Option<bool>);
fn signatures(paths: &StorePaths, shop: &str) -> Result<HashMap<String, Signature>> {
    Ok(store(paths)?.business_read(|db| {
        let mut q = db.prepare("SELECT data FROM chat_conversations WHERE app_id=?1")?;
        let rows = q.query_map([shop], |r| r.get::<_, String>(0))?;
        let mut result = HashMap::new();
        for raw in rows {
            let c: crate::chat::Conversation = serde_json::from_str(&raw?)?;
            result.insert(c.id, (c.updated_at, c.preview, c.unread, c.allow_reply));
        }
        Ok(result)
    })?)
}
fn stale_threads(
    paths: &StorePaths,
    shop: &str,
    before: &HashMap<String, Signature>,
) -> Result<Vec<String>> {
    Ok(store(paths)?.business_read(|db| {
        let mut q = db.prepare("SELECT c.data,s.inbox_updated_at,EXISTS(SELECT 1 FROM chat_messages m WHERE m.conversation_id=c.id AND json_extract(m.data,'$.kind')='legacy_offer_request' AND json_extract(m.data,'$.payload.data.entity.status')=10) FROM chat_conversations c LEFT JOIN chat_detail_sync s ON s.conversation_id=c.id WHERE c.app_id=?1 ORDER BY c.updated_at DESC,c.id")?;
        let rows = q.query_map([shop], |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<i64>>(1)?,r.get::<_,bool>(2)?)))?;
        let mut result = Vec::new();
        for row in rows {
            let (raw, synced, pending) = row?;
            let c: crate::chat::Conversation = serde_json::from_str(&raw)?;
            let signature = (c.updated_at,c.preview,c.unread,c.allow_reply);
            if synced.is_none_or(|at| at < c.updated_at) || signature.2 || pending || before.get(&c.id) != Some(&signature) {
                result.push(c.id);
            }
        }
        Ok(result)
    })?)
}

pub(super) async fn refresh_with<F, Fut>(
    paths: &StorePaths,
    command: &str,
    shop: Option<&str>,
    chat: Option<&str>,
    options: &ListOptions,
    mut sync: F,
) -> Result<Value>
where
    F: FnMut(String, Option<String>) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    if !matches!(command, "chats.list" | "messages.list" | "offers.list")
        || options.cursor.is_some()
    {
        return Err(ToolError::usage(
            "refresh 只用于列表首页；后续分页沿用 cursor，不重复刷新",
        ));
    }
    // Validate arguments and object ownership before any network side effects.
    query(paths, command, shop, chat, None, options)?;
    let targets: Vec<String> = store(paths)?.business_read(|db| {
        let products = query::product_filter(db, options.has_products)?;
        let mut q = db.prepare(&format!("SELECT a.id FROM app_instances a WHERE ({}) AND ({products}) AND (?1 IS NULL OR a.id=?1) ORDER BY a.created_at,a.id",query::ELIGIBLE_SHOP))?;
        q.query_map([shop], |r| r.get(0))?.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    })?;
    let mut errors = Vec::new();
    for id in &targets {
        if let Some(chat) = chat {
            if let Err(error) = sync(id.clone(), Some(chat.into())).await {
                errors.push(json!({"shop_id":id,"chat_id":chat,"error":error}));
            }
            continue;
        }
        let before = signatures(paths, id)?;
        if let Err(error) = sync(id.clone(), None).await {
            errors.push(json!({"shop_id":id,"error":error}));
            continue;
        }
        if command != "chats.list" {
            for chat in stale_threads(paths, id, &before)? {
                if let Err(error) = sync(id.clone(), Some(chat.clone())).await {
                    errors.push(json!({"shop_id":id,"chat_id":chat,"error":error}));
                }
            }
        }
    }
    let mut response = query(paths, command, shop, chat, None, options)?;
    if response.get("meta").is_none() {
        response["meta"] = json!({});
    }
    response["meta"]["checked_shops"] = json!(targets.len());
    response["meta"]["refreshed_at"] = json!(chrono::Utc::now().timestamp());
    if !errors.is_empty() {
        response["meta"]["partial"] = json!(true);
        response["meta"]["errors"] = json!(errors);
    }
    Ok(response)
}
