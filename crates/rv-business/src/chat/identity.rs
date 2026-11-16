//! Canonical gateway message identity. Scope is the owning conversation.
//! Bridged messages use business entities, never regenerated envelope UUIDs.
use serde_json::Value;

fn valid_id(value: &Value) -> Result<String, String> {
    value.as_str().map(str::to_owned).or_else(|| value.as_u64().map(|n| n.to_string()))
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .ok_or_else(|| "消息缺少有效的业务实体 ID".into())
}

pub(super) fn entity_id(message: &Value) -> Result<Option<String>, String> {
    let data = &message["data"];
    let (namespace, value) = match message["message_type"].as_str().unwrap_or("") {
        "legacy_reply" => ("reply", &data["entity"]["id"]),
        "reply_plain" => ("reply", &data["id"]),
        "legacy_portal_message" => ("portal", &data["entity"]["id"]),
        "legacy_offer" => ("legacy_offer", &data["id"]),
        "legacy_offer_request" => {
            let entity = &data["entity"]["offer_request_id"];
            let outer = &data["id"];
            if !entity.is_null() && !outer.is_null() && valid_id(entity)? != valid_id(outer)? {
                return Err("出价消息业务 ID 不一致".into());
            }
            ("legacy_offer_request", if entity.is_null() { outer } else { entity })
        }
        // Native messages retain their platform message ID. legacy_action / legacy_status have
        // no entity ID and is reconciled as a snapshot after complete pagination.
        "legacy_action" | "legacy_status" => return Ok(None),
        kind if kind.starts_with("legacy_") => return Err(format!("尚未定义该消息类型的业务身份：{kind}")),
        _ => return Ok(None),
    };
    valid_id(value).map(|id| Some(format!("{namespace}:{id}")))
}

pub(super) fn remote_id(message: &Value) -> Result<String, String> {
    match entity_id(message)? {
        Some(id) => Ok(id),
        None => valid_id(&message["id"]),
    }
}
