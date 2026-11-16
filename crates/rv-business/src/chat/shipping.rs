//! Shipping documents use the same account and proxy as their conversation.
pub mod address_generator;
mod context;
mod workflow;
use super::*;
use rv_core::{
    StorePaths,
    workspace::{AppId, TokenSource, WorkspaceStore},
};
use std::time::Duration;
pub use workflow::{AddressForm, Preparation, ShippingDraft, prepare, submit};

pub struct ActionCard {
    pub title: String,
    pub body: String,
    pub sold: bool,
    pub shipping: bool,
}
pub fn action_card(message: &Message) -> Option<ActionCard> {
    let data = &message.payload["data"];
    if !matches!(message.kind.as_str(), "legacy_action" | "legacy_status")
        || data["is_message_content_hidden"].as_bool() == Some(true)
        || data["entity"]["is_hidden"].as_bool() == Some(true)
    {
        return None;
    }
    let title = super::notice::plain_text(data["entity"]["title"].as_str()?);
    if title.trim().is_empty() {
        return None;
    }
    Some(ActionCard {
        title,
        body: if message.kind == "legacy_status" {
            super::notice::plain_text(data["entity"]["subtitle"].as_str().unwrap_or(""))
        } else {
            message.body.clone()
        },
        sold: data["event_group"] == "sale" && data["event_type"] == "success",
        shipping: has_label_action(message),
    })
}
pub fn has_label_action(message: &Message) -> bool {
    message.kind == "legacy_action"
        && message.payload["data"]["is_message_content_hidden"].as_bool() != Some(true)
        && message.payload["data"]["entity"]["is_hidden"].as_bool() != Some(true)
        && message.payload["data"]["entity"]["actions"]
            .as_array()
            .is_some_and(|actions| {
                actions.iter().any(|a| {
                    matches!(
                        a["action"].as_str(),
                        Some("get_shipping_label" | "download_shipping_label")
                    )
                })
            })
}
fn order_id(c: &Conversation) -> Result<String, String> {
    let data = &c.payload["data"];
    let value = data
        .get("transaction_id")
        .or_else(|| data.get("order_id"))
        .or_else(|| data.get("escrow_order_id"))
        .ok_or("缺少订单 ID")?;
    let id = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|v| v.to_string()))
        .ok_or("订单 ID 无效")?;
    if id.is_empty()
        || id.len() > 24
        || !id.bytes().all(|b| b.is_ascii_digit())
        || id.bytes().all(|b| b == b'0')
    {
        return Err("订单 ID 无效".into());
    }
    Ok(id)
}
fn admit(store: &WorkspaceStore, id: &AppId) -> Result<(), String> {
    let app = store.load(id).map_err(|e| e.to_string())?;
    if app.archived || store.token_source(id).map_err(|e| e.to_string())? != TokenSource::Rv {
        return Err("账号已归档或已交给手机".into());
    }
    Ok(())
}
async fn fetch(
    paths: StorePaths,
    id: AppId,
    key: String,
    message: String,
    download: bool,
) -> Result<(Value, Vec<u8>), String> {
    crate::executor::runtime()?
        .spawn(async move {
            let mut session = context::Session::open(paths, id, key, message).await?;
            let shipment = shipment_id(&session.conversation, &session.message)?;
            let reply = session.label(&shipment).await?;
            let bytes = if download {
                session.pdf(&reply).await?
            } else {
                Vec::new()
            };
            Ok((reply, bytes))
        })
        .await
        .map_err(|_| "面单操作中断".to_owned())?
}

fn same_label_snapshot(
    old_c: &Conversation,
    old: &Message,
    new_c: &Conversation,
    new: &Message,
) -> bool {
    if !has_label_action(old) || !has_label_action(new) || old.kind != new.kind {
        return false;
    }
    let a = &old.payload["data"];
    let b = &new.payload["data"];
    if a["event_group"] != b["event_group"] || a["event_type"] != b["event_type"] {
        return false;
    }
    matches!((order_id(old_c),order_id(new_c),shipment_id(old_c,old),shipment_id(new_c,new)),(Ok(a),Ok(b),Ok(c),Ok(d)) if a==b && c==d)
}
fn shipment_id(c: &Conversation, m: &Message) -> Result<String, String> {
    let actions = m.payload["data"]["entity"]["actions"].as_array();
    let value = c.payload["data"]
        .get("shipment_id")
        .or_else(|| m.payload["data"]["entity"].get("shipment_id"))
        .or_else(|| {
            actions
                .and_then(|a| {
                    a.iter().find(|a| {
                        matches!(
                            a["action"].as_str(),
                            Some("get_shipping_label" | "download_shipping_label")
                        )
                    })
                })
                .and_then(|a| a.get("shipment_id"))
        });
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return linked_shipment_id(c, m);
    };
    let id = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|v| v.to_string()))
        .ok_or("物流 ID 无效")?;
    if id.is_empty()
        || id.len() > 128
        || !id.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'-')
    {
        return Err("物流 ID 无效".into());
    }
    Ok(id)
}
fn linked_shipment_id(c: &Conversation, m: &Message) -> Result<String, String> {
    let order = order_id(c)?;
    let mut found = None;
    for link in super::notice::hrefs(
        m.payload["data"]["entity"]["subtitle"]
            .as_str()
            .unwrap_or(""),
    ) {
        let Ok(url) = reqwest::Url::parse(&link) else {
            continue;
        };
        if url.scheme() != "vintedfr"
            || url.host_str() != Some("shipment")
            || url.path() != "/drop_off_point_map"
        {
            continue;
        }
        let pairs = url.query_pairs().collect::<Vec<_>>();
        let transactions = pairs
            .iter()
            .filter(|(k, _)| k == "transaction_id")
            .map(|(_, v)| v.as_ref())
            .collect::<Vec<_>>();
        let shipments = pairs
            .iter()
            .filter(|(k, _)| k == "shipment_id")
            .map(|(_, v)| v.as_ref())
            .collect::<Vec<_>>();
        if transactions != vec![order.as_str()] || shipments.len() != 1 {
            return Err("消息中的物流链接与订单不一致".into());
        }
        let id = shipments[0];
        if id.is_empty() || id.len() > 24 || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("物流链接 ID 无效".into());
        }
        if found.as_deref().is_some_and(|previous| previous != id) {
            return Err("消息包含不一致的物流 ID".into());
        }
        found = Some(id.to_owned());
    }
    found.ok_or("当前会话未提供物流 ID，暂无法下载面单；请在 Vinted 查看发货资料".into())
}
fn document_url(reply: &Value) -> Result<reqwest::Url, String> {
    let raw = reply["label_url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("面单尚未生成，需要先在 Vinted 确认发货资料")?;
    let url = reqwest::Url::parse(raw).map_err(|_| "面单地址无效")?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("面单地址无效".into());
    }
    Ok(url)
}

pub async fn instructions(
    paths: StorePaths,
    id: AppId,
    key: String,
    message: String,
) -> Result<Value, String> {
    fetch(paths, id, key, message, false)
        .await
        .map(|(reply, _)| reply)
}
pub async fn download(
    paths: StorePaths,
    id: AppId,
    key: String,
    message: String,
) -> Result<Vec<u8>, String> {
    fetch(paths, id, key, message, true)
        .await
        .map(|(_, bytes)| bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn message() -> Message {
        serde_json::from_value(json!({"id":"local","remote_id":"remote","outgoing":false,"sender_id":"0","created_at":1,"kind":"legacy_action","body":"Buyer paid for verification and shipping.","status":"received","images":[],"payload":{"data":{"event_group":"sale","event_type":"success","entity":{"title":"Vendu ! (avec Vérification de l’article)","actions":[{"action":"get_shipping_label"}]}}}})).unwrap()
    }
    #[test]
    fn sold_card_keeps_title_and_shipping_operation() {
        let m = message();
        let card = action_card(&m).unwrap();
        assert!(card.sold && card.shipping);
        assert_eq!(card.title, "Vendu ! (avec Vérification de l’article)");
        assert_eq!(card.body, m.body);
    }
    #[test]
    fn hidden_or_unrelated_actions_are_not_downloadable() {
        let mut m = message();
        m.payload["data"]["entity"]["is_hidden"] = json!(true);
        assert!(!has_label_action(&m));
        assert!(action_card(&m).is_none());
        m.payload["data"]["entity"]["is_hidden"] = json!(false);
        m.payload["data"]["entity"]["actions"][0]["action"] = json!("cancel_order");
        assert!(!has_label_action(&m));
    }
    #[test]
    fn an_order_id_is_never_used_as_a_shipment_id() {
        let c:Conversation=serde_json::from_value(json!({"id":"c","app_id":"0644840F-0E96-4262-B39C-98928312D77D","remote_id":"remote-c","title":"Buyer","account":"Store","bundle":"lt.manodrabuziai.fr","avatar":null,"preview":"","updated_at":1,"unread":false,"allow_reply":true,"kind":"order","items":[],"payload":{"data":{"escrow_order_id":"123","order_id":"123"}}})).unwrap();
        assert_eq!(order_id(&c).unwrap(), "123");
        assert!(shipment_id(&c, &message()).is_err());
        let mut linked = message();
        linked.payload["data"]["entity"]["subtitle"] = json!(
            "<a href='vintedfr://shipment/drop_off_point_map?transaction_id=123&amp;shipment_id=456'>point</a>"
        );
        assert_eq!(shipment_id(&c, &linked).unwrap(), "456");
        let mut refreshed = linked.clone();
        refreshed.remote_id = Some("new-wrapper".into());
        assert!(same_label_snapshot(&c, &linked, &c, &refreshed));
        refreshed.payload["data"]["entity"]["subtitle"] = json!(
            "<a href='vintedfr://shipment/drop_off_point_map?transaction_id=123&amp;shipment_id=789'>point</a>"
        );
        assert!(!same_label_snapshot(&c, &linked, &c, &refreshed));
        linked.payload["data"]["entity"]["subtitle"] = json!(
            "<a href='vintedfr://shipment/drop_off_point_map?transaction_id=999&amp;shipment_id=456'>point</a>"
        );
        assert!(shipment_id(&c, &linked).is_err());
        let mut c = c;
        c.payload["data"]["shipment_id"] = json!("abc-456");
        assert_eq!(shipment_id(&c, &message()).unwrap(), "abc-456");
    }
    #[test]
    fn document_url_requires_a_real_https_document_address() {
        assert!(
            document_url(
                &json!({"label_url":"https://labels.vinted.net/document.pdf?signature=abc"})
            )
            .is_ok()
        );
        for url in [
            "http://labels.vinted.net/file",
            "file:///tmp/file",
            "https://user:secret@host/file",
            "",
        ] {
            assert!(document_url(&json!({"label_url":url})).is_err());
        }
        assert!(
            document_url(&json!({"shipping_instructions":{"carrier":{},"instructions":"..."}}))
                .is_err()
        );
    }
}
