//! Account and proxy scoped shipping session; every network step rechecks ownership.
use super::*;
use crate::AppAuth;
pub(super) struct Session {
    pub paths: StorePaths,
    pub id: AppId,
    pub store: WorkspaceStore,
    pub conversation: Conversation,
    pub message: Message,
    pub order: String,
    route: crate::network::Route,
    _lease: Option<crate::network::Lease>,
    runner: crate::OfflineRunner,
    auth: AppAuth,
    _account: tokio::sync::OwnedMutexGuard<()>,
}
impl Session {
    pub async fn open(
        paths: StorePaths,
        id: AppId,
        key: String,
        message: String,
    ) -> Result<Self, String> {
        let account = account_gate(&paths, &id)?;
        let _account = account.lock_owned().await;
        let store = WorkspaceStore::open(&paths).map_err(|e| e.to_string())?;
        admit(&store, &id)?;
        let c: Conversation = store
            .business_read(|db| {
                db.query_row(
                    "SELECT data FROM chat_conversations WHERE id=?1 AND app_id=?2",
                    rusqlite::params![key, id.as_str()],
                    |r| r.get::<_, String>(0),
                )
                .map_err(Into::into)
            })
            .map_err(|_| "会话不属于当前店铺")
            .and_then(|s| serde_json::from_str(&s).map_err(|_| "会话数据无效"))?;
        if c.bundle != "lt.manodrabuziai.fr" {
            return Err("此 App 不支持物流面单".into());
        }
        let m = super::thread(&paths, &key)?
            .messages
            .into_iter()
            .find(|m| m.id == message)
            .ok_or("消息不存在")?;
        if !has_label_action(&m) {
            return Err("该消息没有面单操作".into());
        }
        let order = order_id(&c)?;
        let remote_message = m.remote_id.clone().ok_or("缺少消息业务 ID")?;
        let runner = crate::OfflineRunner::new(None)?;
        let (route, _lease) =
            crate::network::acquire_route(&paths, &id, &runner.client, true).await?;
        admit(&store, &id)?;
        route.validate_binding(&paths, &id)?;
        let (auth, admitted_source) = runner.admit_operation(&paths, &id, true).await?;
        let runner = crate::OfflineRunner {
            client: route.client.clone(),
            credentials: Some((paths.clone(), id.clone())),
            interactive: true,
            prepared_for: Some((paths.database.clone(), id.clone(), admitted_source)),
        };
        // Refresh the gateway entity before resolving a shipment. An escrow order
        // ID is not a shipment ID and must never be substituted for it.
        let plugin = strategy(&c.bundle).ok_or("此 App 不支持物流面单")?;
        let super::service::ChatResult::Thread(fresh) = tokio::time::timeout(
            Duration::from_secs(75),
            runner.chat_fetch(
                plugin.as_ref(),
                &store.load(&id).map_err(|e| e.to_string())?,
                &auth,
                &Action::Thread(c.remote_id.clone()),
            ),
        )
        .await
        .map_err(|_| "刷新面单状态超时")??
        else {
            return Err("会话详情无效".into());
        };
        let current = fresh
            .messages
            .iter()
            .find(|v| {
                v.remote_id.as_deref() == Some(remote_message.as_str())
                    || same_label_snapshot(&c, &m, &fresh.conversation, v)
                    || (order_id(&fresh.conversation).ok().as_deref() == Some(order.as_str())
                        && has_label_action(v)
                        && v.payload["data"]["event_group"] == m.payload["data"]["event_group"]
                        && v.payload["data"]["event_type"] == m.payload["data"]["event_type"])
            })
            .ok_or("面单消息已变化，请刷新会话")?;
        if !has_label_action(current) || order_id(&fresh.conversation)? != order {
            return Err("订单状态已变化，请刷新会话".into());
        }

        let message = current.clone();
        Ok(Self {
            paths,
            id,
            store,
            conversation: bind_fresh(fresh.conversation, &c)?,
            message,
            order,
            route,
            _lease,
            runner,
            auth,
            _account,
        })
    }
    pub fn check(&self) -> Result<(), String> {
        admit(&self.store, &self.id)?;
        self.route.validate_binding(&self.paths, &self.id)
    }
    pub async fn exchange(
        &mut self,
        method: reqwest::Method,
        url: String,
        body: Option<Value>,
    ) -> Result<Value, String> {
        self.check()?;
        let stage = if url.ends_with("/shipping_address") {
            "发货地址"
        } else if url.ends_with("/shipping_phone_number") {
            "联系电话"
        } else {
            "物流接口"
        };
        let mut request =
            crate::device_headers(self.runner.client.request(method, url), &self.auth)
                .bearer_auth(&self.auth.access_token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        tokio::time::timeout(Duration::from_secs(75), async {
            let mut response = self
                .runner
                .send_authenticated_classified(request, &self.auth, false)
                .await
                .map_err(crate::HttpRequestFailure::message)?;
            let status = response.status();
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| "物流接口响应中断")?
            {
                if bytes.len() + chunk.len() > 1024 * 1024 {
                    return Err("物流接口响应超过限制".into());
                }
                bytes.extend_from_slice(&chunk);
            }
            let reply: Value = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).map_err(|_| "物流接口返回格式无效")?
            };
            if !status.is_success() {
                return Err(crate::redact_http_detail(
                    api_error(stage, status.as_u16(), &reply),
                    &self.auth,
                ));
            }
            Ok(reply)
        })
        .await
        .map_err(|_| "物流请求超时".to_owned())?
    }

    pub async fn order(&mut self, body: Value) -> Result<(), OrderFailure> {
        self.check().map_err(OrderFailure::Rejected)?;
        let request = crate::device_headers(
            self.runner.client.put(format!(
                "https://www.vinted.com/api/v2/transactions/{}/shipment/order",
                self.order
            )),
            &self.auth,
        )
        .bearer_auth(&self.auth.access_token)
        .json(&body);
        let mut response = tokio::time::timeout(
            Duration::from_secs(75),
            self.runner
                .send_authenticated_classified(request, &self.auth, false),
        )
        .await
        .map_err(|_| OrderFailure::Unknown)?
        .map_err(|e| match e {
            crate::HttpRequestFailure::NotSent(e) => OrderFailure::Rejected(e),
            crate::HttpRequestFailure::Unknown(_) => OrderFailure::Unknown,
        })?;
        let status = response.status();
        if !status.is_success() && !status.is_client_error() {
            return Err(OrderFailure::Unknown);
        }
        let bytes = tokio::time::timeout(Duration::from_secs(30), async {
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| OrderFailure::Unknown)? {
                if bytes.len() + chunk.len() > 1024 * 1024 {
                    return Err(OrderFailure::Unknown);
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| OrderFailure::Unknown)??;
        if status.is_client_error() {
            let reply: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            return Err(OrderFailure::Rejected(crate::redact_http_detail(
                api_error("面单", status.as_u16(), &reply),
                &self.auth,
            )));
        }
        order_ack(&bytes)
    }

    pub async fn label(&mut self, shipment: &str) -> Result<Value, String> {
        self.exchange(
            reqwest::Method::GET,
            format!("https://www.vinted.com/api/v2/shipments/{shipment}/label_url"),
            None,
        )
        .await
    }
    pub async fn pdf(&mut self, reply: &Value) -> Result<Vec<u8>, String> {
        let url = document_url(reply)?;
        self.check()?;
        let documents = self.route.for_images(&self.paths, &self.id)?;
        let bytes = tokio::time::timeout(Duration::from_secs(75), async {
            let mut response = documents
                .client
                .get(url)
                .send()
                .await
                .map_err(|_| "面单下载失败")?;
            if !response.status().is_success() {
                return Err(format!(
                    "面单下载失败（HTTP {}）",
                    response.status().as_u16()
                ));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| "面单下载中断")? {
                if bytes.len() + chunk.len() > 20 * 1024 * 1024 {
                    return Err("面单文件超过 20 MB".into());
                }
                bytes.extend_from_slice(&chunk);
            }
            if !bytes.starts_with(b"%PDF-") {
                return Err("服务器未返回 PDF 面单".into());
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| "面单下载超时")??;
        self.check()?;
        Ok(bytes)
    }
}

pub(super) fn bind_fresh(
    mut fresh: Conversation,
    cached: &Conversation,
) -> Result<Conversation, String> {
    if fresh.remote_id != cached.remote_id || fresh.app_id != cached.app_id {
        return Err("刷新会话身份与店铺不一致".into());
    }
    fresh.id = cached.id.clone();
    Ok(fresh)
}

pub(super) enum OrderFailure {
    Rejected(String),
    Unknown,
}
fn account_gate(
    paths: &StorePaths,
    id: &AppId,
) -> Result<std::sync::Arc<tokio::sync::Mutex<()>>, String> {
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    type Gates =
        std::collections::HashMap<(std::path::PathBuf, String), Weak<tokio::sync::Mutex<()>>>;
    static GATES: OnceLock<Mutex<Gates>> = OnceLock::new();
    let key = (
        std::fs::canonicalize(&paths.database).map_err(|_| "店铺数据库不可用")?,
        id.as_str().to_owned(),
    );
    let mut gates = GATES.get_or_init(Default::default).lock().unwrap();
    gates.retain(|_, v| v.strong_count() > 0);
    if let Some(gate) = gates.get(&key).and_then(Weak::upgrade) {
        return Ok(gate);
    }
    let gate = Arc::new(tokio::sync::Mutex::new(()));
    gates.insert(key, Arc::downgrade(&gate));
    Ok(gate)
}

fn api_error(stage: &str, status: u16, reply: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(errors) = reply["errors"].as_array() {
        for error in errors.iter().take(10) {
            let field = error["field"].as_str().unwrap_or("");
            let name = match field {
                "base" => "平台",
                "postal_code" => "邮编",
                "full_name" => "姓名",
                "city" => "城市",
                "line_1" => "地址",
                "region" => "地区",
                "shipping_phone_number" | "phone_number" => "电话",
                _ => field,
            };
            if let Some(message) = error["value"]
                .as_str()
                .or_else(|| error["message"].as_str())
            {
                parts.push(format!(
                    "{name}：{}",
                    message.chars().take(300).collect::<String>()
                ));
            }
        }
    }
    let detail = if parts.is_empty() {
        reply["message"]
            .as_str()
            .unwrap_or("请求未成功")
            .chars()
            .take(300)
            .collect::<String>()
    } else {
        parts.join("；")
    };
    format!("{stage}提交失败（HTTP {status}）：{detail}")
}

fn order_ack(bytes: &[u8]) -> Result<(), OrderFailure> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| OrderFailure::Unknown)?;
    if !value.is_object() {
        return Err(OrderFailure::Unknown);
    }
    let code = value.get("code").filter(|v| !v.is_null());
    let code = code
        .map(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|v| v.parse::<i64>().ok()))
                .ok_or(OrderFailure::Unknown)
        })
        .transpose()?;
    let nonzero = code.is_some_and(|v| v != 0);
    let errors = value.get("errors").is_some_and(|v| match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::String(v) => !v.is_empty(),
        _ => true,
    });
    if nonzero || errors {
        return Err(OrderFailure::Rejected(
            "平台未接受面单申请，请核对发货资料后重试".into(),
        ));
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wallet_activation_refusal_is_not_hidden_by_generic_http_400() {
        let reply = serde_json::json!({"code":99,"message":"Sorry, there are some errors","errors":[{"field":"base","value":"Tu dois activer ton porte-monnaie Vinted dans Mon Profil > Porte-monnaie"}]});
        let error = api_error("面单", 400, &reply);
        assert!(error.contains("activer ton porte-monnaie"));
        assert!(error.contains("HTTP 400"));
        assert!(!error.contains("Sorry"));
    }
    #[test]
    fn address_422_preserves_postal_validation_detail() {
        let reply = serde_json::json!({"code":99,"message":"Sorry, there are some errors","errors":[{"field":"postal_code","value":"Merci de saisir un Code postal valide"}]});
        let error = api_error("发货地址", 422, &reply);
        assert!(error.contains("邮编：Merci de saisir un Code postal valide"));
        assert!(error.contains("HTTP 422"));
        assert!(!error.contains("Sorry"));
    }
    #[test]
    fn http_success_does_not_hide_business_rejection_or_truncation() {
        assert!(order_ack(br#"{"code":0}"#).is_ok());
        for bytes in [
            br#"{"code":104}"#.as_slice(),
            br#"{"code":0,"errors":[{"value":"private detail"}]}"#,
        ] {
            assert!(matches!(order_ack(bytes), Err(OrderFailure::Rejected(_))));
        }
        for bytes in [
            b"".as_slice(),
            b"{",
            b"null",
            br#"{"code":{}}"#,
            br#"{"code":true}"#,
            br#"{"code":"garbled"}"#,
        ] {
            assert!(matches!(order_ack(bytes), Err(OrderFailure::Unknown)));
        }
    }
}
