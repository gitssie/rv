//! Explicit offer mutations share authenticated HTTP and account-bound proxy leases.
mod automatic;
pub(super) use automatic::{start_auto_recovery,recovery_active};
use super::*;
use crate::OfflineRunner;
use rusqlite::{OptionalExtension, params};
use rv_core::{
    StorePaths,
    workspace::{AppId, WorkspaceStore},
};
use serde_json::json;
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum OfferMutation {
    Accept,
    Reject,
    Counter(String),
}
impl OfferMutation {
    fn action(&self) -> OfferAction {
        match self {
            Self::Accept => OfferAction::Accept,
            Self::Reject => OfferAction::Reject,
            Self::Counter(_) => OfferAction::Counter,
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Accept => "接受出价",
            Self::Reject => "驳回出价",
            Self::Counter(_) => "还价",
        }
    }
}
pub fn normalize_offer_amount(input: &str) -> Result<String, String> {
    let text = input.trim().replace(',', ".");
    let mut parts = text.split('.');
    let whole = parts.next().unwrap_or("");
    let fraction = parts.next().unwrap_or("");
    if parts.next().is_some()
        || whole.is_empty()
        || whole.len() > 8
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 2
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("请输入有效金额，最多两位小数".into());
    }
    let whole: u64 = whole.parse().map_err(|_| "金额无效")?;
    let cents = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().unwrap() * 10,
        _ => fraction.parse::<u64>().unwrap(),
    };
    if whole == 0 && cents == 0 {
        return Err("金额必须大于零".into());
    }
    Ok(format!("{whole}.{cents:02}"))
}
fn numeric_id(value: &Value) -> Result<String, String> {
    let id = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))
        .ok_or("缺少交易业务 ID")?;
    if id.is_empty()
        || id.len() > 24
        || !id.bytes().all(|b| b.is_ascii_digit())
        || id.bytes().all(|b| b == b'0')
    {
        return Err("交易业务 ID 无效".into());
    }
    Ok(id)
}
// Vinted 26.40 original constructors: accept/reject 0x52990/0x529a4,
// shared PUT builder 0x529b8; seller POST /offers builder 0x5a6a0.
fn plan(
    base: &str,
    c: &Conversation,
    m: &Message,
    mutation: &OfferMutation,
) -> Result<ChatRequest, String> {
    let details = offer_details(m, c).ok_or("不是可操作的出价消息")?;
    if !details.actions.contains(&mutation.action()) {
        return Err("这笔出价已变化或不允许此操作，请刷新会话".into());
    }
    let entity = &m.payload["data"]["entity"];
    let transaction = numeric_id(&entity["transaction_id"])?;
    if numeric_id(&c.payload["data"]["transaction_id"])? != transaction {
        return Err("出价与当前会话的交易不一致".into());
    }
    let (method, path, body) = match mutation {
        OfferMutation::Accept | OfferMutation::Reject => {
            let request = numeric_id(&entity["offer_request_id"])?;
            let suffix = if matches!(mutation, OfferMutation::Accept) {
                "accept"
            } else {
                "reject"
            };
            (
                reqwest::Method::PUT,
                format!("transactions/{transaction}/offer_requests/{request}/{suffix}"),
                None,
            )
        }
        OfferMutation::Counter(amount) => {
            let amount = normalize_offer_amount(amount)?;
            let price: serde_json::Number = amount.parse().map_err(|_| "金额无效")?;
            let currency = entity["price"]["currency_code"]
                .as_str()
                .or_else(|| entity["currency"].as_str())
                .ok_or("缺少出价币种")?;
            if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err("出价币种无效".into());
            }
            (
                reqwest::Method::POST,
                format!("transactions/{transaction}/offers"),
                Some(json!({"offer":{"price":price,"currency":currency}})),
            )
        }
    };
    Ok(ChatRequest {
        method,
        url: format!("{}/{path}", base.trim_end_matches('/')),
        body,
    })
}

pub(in crate::chat) fn writable_in(db: &rusqlite::Connection, id: &AppId) -> Result<(), rv_core::StoreError> {
    let archived: bool = db.query_row(
        "SELECT archived FROM app_instances WHERE id=?1",
        [id.as_str()],
        |r| r.get(0),
    )?;
    if archived
        || WorkspaceStore::token_source_in(db, id.as_str())? != rv_core::workspace::TokenSource::Rv
    {
        return Err(rv_core::StoreError::Invalid(
            "账号已归档或已交给手机，不能操作出价".into(),
        ));
    }
    crate::tasks::admit_access_token(db, id.as_str(), None)
}
fn reply_status(reply: Value) -> Result<(), String> {
    match reply.get("code") {
        None => Ok(()),
        Some(code) => match code.as_i64() {
            Some(0) => Ok(()),
            Some(_) => Err("平台未接受出价操作".into()),
            None => Err("出价操作回执字段无效，结果待确认".into()),
        },
    }
}
fn failure_status(error: &str) -> &'static str {
    if [400, 401, 403, 404, 405, 422, 429]
        .into_iter()
        .any(|code| error.starts_with(&format!("HTTP {code}：")))
        || error == "平台未接受出价操作"
    {
        "failed"
    } else {
        "unknown"
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum OfferSubmission {Submitted,Recovering}
pub async fn apply_offer(
    paths:StorePaths, app:AppId, conversation:String, message:String, mutation:OfferMutation,
)->Result<OfferSubmission,String> {
    apply_context(paths,app,conversation,message,mutation,None,None).await
}
pub(in crate::chat) async fn apply_rule(
    paths:StorePaths, app:AppId, conversation:String, message:String, mutation:OfferMutation, decision:String,
)->Result<OfferSubmission,String> {
    apply_context(paths,app,conversation,message,mutation,Some(decision),None).await
}
pub(crate) async fn apply_tool(paths:StorePaths,app:AppId,conversation:String,message:String,mutation:OfferMutation,operation:String)->Result<OfferSubmission,String> {
    apply_context(paths,app,conversation,message,mutation,None,Some(operation)).await
}
async fn apply_context(
    paths:StorePaths, app:AppId, conversation:String, message:String, mutation:OfferMutation, decision:Option<String>, tool_operation:Option<String>,
)->Result<OfferSubmission,String> {
    crate::executor::runtime()?.spawn(async move {
        let runner=OfflineRunner::new(None)?;
        let record=WorkspaceStore::open(&paths).map_err(|e|e.to_string())?.load(&app).map_err(|e|e.to_string())?;
        let plugin=strategy(&record.bundle_id).ok_or("此 App 不支持出价操作")?;
        match perform_context(&runner,&paths,&app,&conversation,&message,&mutation,plugin.as_ref(),"https://www.vinted.com/api/v2",decision.as_deref(),tool_operation.as_deref()).await {
            Ok(())=>Ok(OfferSubmission::Submitted),
            Err(error)=>if start_auto_recovery(&paths,&app,&conversation).unwrap_or(false) {Ok(OfferSubmission::Recovering)} else {Err(error)},
        }
    }).await.map_err(|e|format!("出价操作中断，结果待确认：{e}"))?
}
#[cfg(test)]
async fn perform(
    runner: &OfflineRunner,
    paths: &StorePaths,
    id: &AppId,
    key: &str,
    message: &str,
    mutation: &OfferMutation,
    plugin: &dyn ChatStrategy,
    base: &str,
) -> Result<(), String> {
    perform_context(runner,paths,id,key,message,mutation,plugin,base,None,None).await
}
async fn perform_context(
    runner: &OfflineRunner,
    paths: &StorePaths,
    id: &AppId,
    key: &str,
    message: &str,
    mutation: &OfferMutation,
    plugin: &dyn ChatStrategy,
    base: &str,
    decision: Option<&str>,
    tool_operation: Option<&str>,
) -> Result<(), String> {
    let (_, admitted_source) = runner
        .admit_operation(paths, id, decision.is_none())
        .await?;
    let _process_guard = crate::executor::process_lock(paths, id, "business").await?;
    if let OfferMutation::Counter(amount) = mutation {
        normalize_offer_amount(amount)?;
    }
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_read(|db| writable_in(db, id))
        .map_err(|e| e.to_string())?;
    let owned = store
        .business_read(|db| {
            db.query_row(
                "SELECT data FROM chat_conversations WHERE id=?1 AND app_id=?2",
                params![key, id.as_str()],
                |r| r.get::<_, String>(0),
            )
            .map_err(Into::into)
        })
        .map_err(|_| "会话不属于当前店铺")?;
    let cached: Conversation = serde_json::from_str(&owned).map_err(|_| "会话数据无效")?;
    let initial = super::thread(paths, key)?
        .messages
        .into_iter()
        .find(|m| m.id == message)
        .ok_or("消息已不存在，请刷新")?;
    if initial.payload["_rv_offer_action_status"]
        .as_str()
        .is_some_and(|s| s != "failed")
    {
        return Err("该出价已有提交记录，请刷新核对结果，不能重复提交".into());
    }
    let remote_message = initial
        .remote_id
        .as_deref()
        .ok_or("缺少消息业务 ID")?
        .to_owned();
    let (route, _lease) =
        crate::network::acquire_route(paths, id, &runner.client, plugin.requires_proxy()).await?;
    let app = store.load(id).map_err(|e| e.to_string())?;
    if app.archived {
        return Err("账号已归档".into());
    }
    let auth = store
        .request_auth(id)
        .map_err(|e| e.to_string())?
        .ok_or("账号凭据缺失")?;
    let runner = OfflineRunner {
        client: route.client.clone(),
        credentials: Some((paths.clone(), id.clone())),
        interactive: true,
        prepared_for: Some((paths.database.clone(), id.clone(), admitted_source)),
    };
    let fetch = || async {
        route.validate_binding(paths, id)?;
        let super::service::ChatResult::Thread(batch) = runner
            .chat_fetch(
                plugin,
                &app,
                &auth,
                &Action::Thread(cached.remote_id.clone()),
            )
            .await?
        else {
            return Err("会话详情无效".into());
        };
        Ok::<_, String>(batch)
    };
    let before = tokio::time::timeout(Duration::from_secs(75), fetch())
        .await
        .map_err(|_| "读取出价状态超时")??;
    let current = before
        .messages
        .iter()
        .find(|m| m.remote_id.as_deref() == Some(&remote_message))
        .ok_or("出价已不存在，请刷新会话")?;
    // Quote IDs identify immutable offers. Refresh only validates identity and action state.
    if numeric_id(&initial.payload["data"]["entity"]["offer_request_id"])? != numeric_id(&current.payload["data"]["entity"]["offer_request_id"])?
        || numeric_id(&initial.payload["data"]["entity"]["transaction_id"])? != numeric_id(&current.payload["data"]["entity"]["transaction_id"])? {
        return Err("出价业务身份不一致".into());
    }
    store.commit_business_data(id, &json!({}), |db| super::repository::persist_detail(db,id,&before)).map_err(|e|e.to_string())?;
    let request = plan(base, &before.conversation, current, mutation)?;
    route.validate_binding(paths, id)?;
    let attempt_at=super::service::now();
    store.business_transaction(|db| {
        writable_in(db,id)?;
        if let Some(decision)=decision {super::offer_rules::admit(db,decision)?;}
        let old:Option<String>=db.query_row("SELECT status FROM chat_offer_actions WHERE conversation_id=?1 AND remote_message_id=?2",params![key,remote_message],|r|r.get(0)).optional()?;
        if old.as_deref().is_some_and(|s|s!="failed") {return Err(rv_core::StoreError::Invalid("该出价已有提交记录，请刷新核对结果，不能重复提交".into()));}
        db.execute("INSERT INTO chat_offer_actions(conversation_id,remote_message_id,action,status,updated_at) VALUES(?1,?2,?3,'running',?4) ON CONFLICT(conversation_id,remote_message_id) DO UPDATE SET action=excluded.action,status='running',updated_at=excluded.updated_at,agent_operation_id=NULL",params![key,remote_message,mutation.label(),attempt_at])?;
        db.execute("UPDATE chat_offer_actions SET decision_id=?3,origin=?4 WHERE conversation_id=?1 AND remote_message_id=?2",params![key,remote_message,decision,if decision.is_some(){"rule"}else{"manual"}])?;
        db.execute("UPDATE chat_offer_actions SET agent_operation_id=?3 WHERE conversation_id=?1 AND remote_message_id=?2",params![key,remote_message,tool_operation])?;
        crate::agent::record_conversation(db,key)?;
        if let Some(decision)=decision {
            db.execute("INSERT INTO offer_action_attempts VALUES(?1,?2,'提交','running','',?3)",params![uuid::Uuid::new_v4().to_string(),decision,attempt_at])?;
        }
        Ok(())
    }).map_err(|e|e.to_string())?;
    // Final account/proxy admission immediately before handing the request to HTTP.
    if let Err(error) = store
        .business_read(|db| {writable_in(db,id)?;if let Some(decision)=decision {super::offer_rules::admit(db,decision)?;}Ok(())})
        .map_err(|e| e.to_string())
        .and_then(|_| route.validate_binding(paths, id))
    {
        store.business_transaction(|db| {db.execute("UPDATE chat_offer_actions SET status='failed' WHERE conversation_id=?1 AND remote_message_id=?2 AND status='running' AND updated_at=?3 AND action=?4",params![key,remote_message,attempt_at,mutation.label()])?;crate::agent::record_conversation(db,key)?;Ok(())}).map_err(|e|e.to_string())?;
        return Err(error);
    }
    let (result, not_sent) = match tokio::time::timeout(
        Duration::from_secs(75), runner.chat_exchange_guarded(request, &auth, true, decision),
    ).await {
        Ok(Ok(reply)) => (reply_status(reply), false),
        Ok(Err(error)) => {
            let not_sent=matches!(&error,crate::HttpRequestFailure::NotSent(_));
            (Err(error.message()),not_sent)
        }
        Err(_) => (Err("出价操作超时，结果待确认，请勿重复提交".into()),false),
    };
    let status = match &result {
        Ok(()) => "submitted",
        Err(_) if not_sent => "failed",
        Err(error) => failure_status(error),
    };
    store.business_transaction(|db| {
        if db.execute("UPDATE chat_offer_actions SET status=?3,updated_at=?4 WHERE conversation_id=?1 AND remote_message_id=?2 AND status='running' AND updated_at=?5 AND action=?6",params![key,remote_message,status,super::service::now(),attempt_at,mutation.label()])?!=1 {return Err(rv_core::StoreError::Conflict);}
        crate::agent::record_conversation(db,key)?;Ok(())
    }).map_err(|_|"出价操作结果保存失败，请刷新核对，勿重复提交")?;
    result?;
    let after = tokio::time::timeout(Duration::from_secs(75), fetch())
        .await
        .map_err(|_| "请求已提交，但刷新超时，请核对结果")?
        .map_err(|e| format!("请求已提交，但刷新失败：{e}"))?;
    let confirmed = match mutation {
        OfferMutation::Accept => after
            .messages
            .iter()
            .find(|m| m.remote_id.as_deref() == Some(&remote_message))
            .and_then(|m| offer_details(m, &after.conversation))
            .is_some_and(|o| o.state == OfferState::Accepted),
        OfferMutation::Reject => after
            .messages
            .iter()
            .find(|m| m.remote_id.as_deref() == Some(&remote_message))
            .and_then(|m| offer_details(m, &after.conversation))
            .is_some_and(|o| o.state == OfferState::Rejected),
        OfferMutation::Counter(amount) => after.messages.iter().any(|m| {
            m.outgoing
                && m.kind == "legacy_offer"
                && !before
                    .messages
                    .iter()
                    .any(|old| old.remote_id == m.remote_id)
                && m.payload["data"]["entity"]["price"]["amount"]
                    .as_str()
                    .and_then(|price| normalize_offer_amount(price).ok())
                    == normalize_offer_amount(amount).ok()
                && m.payload["data"]["entity"]["price"]["currency_code"]
                    == current.payload["data"]["entity"]["price"]["currency_code"]
        }),
    };
    store
        .commit_business_data(id, &json!({}), |db| {
            super::repository::persist_detail(db, id, &after)
        })
        .map_err(|e| format!("请求已提交，但消息保存失败：{e}"))?;
    if !confirmed {
        return Err("请求已提交，平台状态待确认，请刷新核对".into());
    }
    Ok(())
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferRecovery { Resolved, Retryable }
async fn recover_perform(runner:&OfflineRunner,paths:&StorePaths,id:&AppId,key:&str,message:&str,plugin:&dyn ChatStrategy)->Result<OfferRecovery,String> {
    let _process_guard=crate::executor::process_lock(paths,id,"business").await?;
    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    let (cached,remote,status,action,updated)=store.business_read(|db| {
        writable_in(db,id)?;
        let conversation:String=db.query_row("SELECT data FROM chat_conversations WHERE id=?1 AND app_id=?2",params![key,id.as_str()],|r|r.get(0))?;
        let remote:String=db.query_row("SELECT remote_id FROM chat_messages WHERE id=?1 AND conversation_id=?2",params![message,key],|r|r.get(0))?;
        let (status,action,updated):(String,String,i64)=db.query_row("SELECT status,action,updated_at FROM chat_offer_actions WHERE conversation_id=?1 AND remote_message_id=?2",params![key,remote],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        Ok((serde_json::from_str::<Conversation>(&conversation)?,remote,status,action,updated))
    }).map_err(|e|e.to_string())?;
    if !matches!(status.as_str(), "running" | "unknown" | "submitted") {
        return Err("这笔出价已可操作，请查看更新后的卡片".into());
    }
    let elapsed = super::service::now().saturating_sub(updated);
    if status == "running" && elapsed < 90 {
        return Err("出价请求仍在处理中，请稍后核对".into());
    }
    let initial = super::thread(paths, key)?
        .messages
        .into_iter()
        .find(|m| m.remote_id.as_deref() == Some(remote.as_str()))
        .ok_or("原出价消息不存在")?;
    let (route, _lease) =
        crate::network::acquire_route(paths, id, &runner.client, plugin.requires_proxy()).await?;
    let app = store.load(id).map_err(|e| e.to_string())?;
    let auth = store
        .request_auth(id)
        .map_err(|e| e.to_string())?
        .ok_or("账号凭据缺失")?;
    let runner = OfflineRunner {
        client: route.client.clone(),
        credentials: Some((paths.clone(), id.clone())),
        interactive: true,
        prepared_for: runner.prepared_for.clone(),
    };
    route.validate_binding(paths, id)?;
    let super::service::ChatResult::Thread(batch) = tokio::time::timeout(
        Duration::from_secs(75),
        runner.chat_fetch(
            plugin,
            &app,
            &auth,
            &Action::Thread(cached.remote_id.clone()),
        ),
    )
    .await
    .map_err(|_| "核对出价超时，请稍后重试")??
    else {
        return Err("会话详情无效".into());
    };
    route.validate_binding(paths, id)?;
    if batch.conversation.app_id != *id || batch.conversation.remote_id != cached.remote_id {
        return Err("平台会话与当前店铺不一致".into());
    }
    let current = batch
        .messages
        .iter()
        .find(|m| m.remote_id.as_deref() == Some(remote.as_str()));
    let decision = (|| {
        let current = current.ok_or("平台未返回原出价，暂不能确认结果")?;
        let old = &initial.payload["data"]["entity"];
        let new = &current.payload["data"]["entity"];
        if numeric_id(&old["offer_request_id"])? != numeric_id(&new["offer_request_id"])?
            || numeric_id(&old["transaction_id"])? != numeric_id(&new["transaction_id"])?
            || numeric_id(&new["transaction_id"])?
                != numeric_id(&batch.conversation.payload["data"]["transaction_id"])?
        {
            return Err("平台返回的出价身份不一致".into());
        }
        let details=offer_details(current,&batch.conversation).ok_or("平台出价状态无法识别")?;
        if matches!(details.state,OfferState::Accepted|OfferState::Rejected) || new["current"]==false {
            return Ok(OfferRecovery::Resolved);
        }
        if details.state!=OfferState::Pending || !details.actions.contains(&OfferAction::Accept) {
            return Err("平台尚未确认这笔出价可重新操作".into());
        }
        if elapsed<90 {return Err("平台仍待处理，请在原请求结束90秒后再次核对".into());}
        if !matches!(action.as_str(),"接受出价"|"驳回出价") {
            return Err("还价结果需核对新报价，不能按原请求待处理直接解除".into());
        }
        Ok::<_,String>(OfferRecovery::Retryable)
    })();
    store.commit_business_data(id,&json!({}),|db| {
        writable_in(db,id)?;
        super::repository::persist_detail(db,id,&batch)?;
        if let Ok(recovery)=&decision {
            let next=if *recovery==OfferRecovery::Retryable {"failed"} else {"submitted"};
            if db.execute("UPDATE chat_offer_actions SET status=?5,updated_at=?6 WHERE conversation_id=?1 AND remote_message_id=?2 AND status=?3 AND updated_at=?4 AND action=?7",params![key,remote,status,updated,next,super::service::now(),action])?!=1 {
                return Err(rv_core::StoreError::Conflict);
            }
            db.execute("INSERT INTO offer_action_attempts(id,decision_id,kind,outcome,detail,created_at) SELECT ?3,decision_id,'核对',?4,'',?5 FROM chat_offer_actions WHERE conversation_id=?1 AND remote_message_id=?2 AND decision_id IS NOT NULL",params![key,remote,uuid::Uuid::new_v4().to_string(),if *recovery==OfferRecovery::Retryable{"未确认提交，可人工处理"}else{"已核对平台状态"},super::service::now()])?;
        }
        crate::agent::record_conversation(db,key)?;
        Ok(())
    }).map_err(|e|e.to_string())?;
    decision
}

#[cfg(test)]
mod tests {
    use super::super::tests::{REMOTE, detail, fixture, server};
    use super::*;
    fn pending() -> Value {
        let mut value = detail();
        value["allow_reply"] = json!(true);
        value["data"] = json!({"current_user_side":"seller","transaction_id":"1001"});
        let mut message = value["messages"][0].clone();
        message["message_type"] = json!("legacy_offer_request");
        message["sender_id"] = json!("other");
        message["data"] = json!({"id":42,"entity":{"offer_request_id":42,"transaction_id":1001,"status":10,"status_title":"En attente","current":true,"price_label":"500,00 €","price":{"amount":"500.0","currency_code":"EUR"},"currency":"EUR"}});
        value["messages"] = json!([message]);
        value
    }
    fn seed(
        paths: &StorePaths,
        store: &mut WorkspaceStore,
        id: &AppId,
        value: &Value,
    ) -> (String, String) {
        let batch = super::super::vinted::VintedChat
            .parse_detail(&store.load(id).unwrap(), REMOTE, value)
            .unwrap();
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, id, &batch))
            .unwrap();
        let c = super::super::conversations(paths).unwrap().remove(0);
        let m = super::super::thread(paths, &c.id)
            .unwrap()
            .messages
            .remove(0);
        (c.id, m.id)
    }
    fn status(store: &WorkspaceStore, c: &str) -> String {
        store
            .business_read(|db| {
                db.query_row(
                    "SELECT status FROM chat_offer_actions WHERE conversation_id=?1",
                    [c],
                    |r| r.get(0),
                )
                .map_err(Into::into)
            })
            .unwrap()
    }
    fn base(mock: &impl ChatStrategy) -> String {
        reqwest::Url::parse(&mock.detail(REMOTE, None).unwrap().url)
            .unwrap()
            .origin()
            .ascii_serialization()
            + "/api/v2"
    }
    #[test]
    fn amount_and_route_contracts_match_original_app() {
        for (input, expected) in [("200", "200.00"), (" 200,5 ", "200.50"), ("0.01", "0.01")] {
            assert_eq!(normalize_offer_amount(input).unwrap(), expected);
        }
        for input in ["0", "-1", "1.234", "NaN", "1e3", "1..2", "", "999999999"] {
            assert!(normalize_offer_amount(input).is_err(), "{input}");
        }
        let (_dir, _paths, store, ids) = fixture();
        let batch = super::super::vinted::VintedChat
            .parse_detail(&store.load(&ids[0]).unwrap(), REMOTE, &pending())
            .unwrap();
        for (mutation, suffix) in [
            (OfferMutation::Accept, "accept"),
            (OfferMutation::Reject, "reject"),
        ] {
            let p = plan(
                "https://www.vinted.com/api/v2",
                &batch.conversation,
                &batch.messages[0],
                &mutation,
            )
            .unwrap();
            assert_eq!(p.method, reqwest::Method::PUT);
            assert!(p.body.is_none());
            assert_eq!(
                p.url,
                format!(
                    "https://www.vinted.com/api/v2/transactions/1001/offer_requests/42/{suffix}"
                )
            );
        }
        let p = plan(
            "https://www.vinted.com/api/v2",
            &batch.conversation,
            &batch.messages[0],
            &OfferMutation::Counter("450,50".into()),
        )
        .unwrap();
        assert_eq!(p.method, reqwest::Method::POST);
        assert!(p.url.ends_with("/transactions/1001/offers"));
        assert_eq!(
            p.body.unwrap(),
            json!({"offer":{"price":450.5,"currency":"EUR"}})
        );
    }
    #[tokio::test]
    async fn actions_mutate_once_refresh_and_preserve_message_identity() {
        for (mutation, new_status, path) in [
            (OfferMutation::Accept, 20, "offer_requests/42/accept"),
            (OfferMutation::Reject, 30, "offer_requests/42/reject"),
            (OfferMutation::Counter("450.50".into()), 10, "offers"),
        ] {
            let (_dir, paths, mut store, ids) = fixture();
            let initial = pending();
            let (c, m) = seed(&paths, &mut store, &ids[0], &initial);
            let mut after = initial.clone();
            after["messages"][0]["data"]["entity"]["status"] = json!(new_status);
            if matches!(&mutation, OfferMutation::Counter(_)) {
                let mut sent = after["messages"][0].clone();
                sent["id"] = json!("new-seller-wrapper");
                sent["message_type"] = json!("legacy_offer");
                sent["sender_id"] = json!("123");
                sent["data"] = json!({"id":88,"entity":{"price":{"amount":"450.50","currency_code":"EUR"},"current":true}});
                after["messages"].as_array_mut().unwrap().push(sent);
            }
            let (mock, http) = server(vec![
                (200, initial.to_string()),
                (200, json!({"code":0}).to_string()),
                (200, after.to_string()),
            ])
            .await;
            let runner = OfflineRunner::new(None).unwrap();
            perform(
                &runner,
                &paths,
                &ids[0],
                &c,
                &m,
                &mutation,
                &mock,
                &base(&mock),
            )
            .await
            .unwrap();
            let requests = http.await.unwrap();
            assert_eq!(requests.len(), 3);
            assert!(
                requests[1]
                    .lines()
                    .next()
                    .unwrap()
                    .contains(&format!("/api/v2/transactions/1001/{path} "))
            );
            assert!(
                requests[1]
                    .to_lowercase()
                    .contains("authorization: bearer fixture-token")
            );
            let t = super::super::thread(&paths, &c).unwrap();
            assert_eq!(
                t.messages.len(),
                if matches!(&mutation, OfferMutation::Counter(_)) {
                    2
                } else {
                    1
                }
            );
            assert!(t.messages.iter().any(|message| message.id == m));
            assert_eq!(status(&store, &c), "submitted");
            // A second explicit click cannot create a second HTTP mutation.
            assert!(
                perform(
                    &runner,
                    &paths,
                    &ids[0],
                    &c,
                    &m,
                    &mutation,
                    &mock,
                    &base(&mock)
                )
                .await
                .is_err()
            );
        }
    }
    #[tokio::test]
    async fn ambiguous_responses_stay_blocked_and_never_replay() {
        for (code, body) in [
            (200, json!({"code":null}).to_string()),
            (200, json!({"code":"0"}).to_string()),
            (200, "broken-json".into()),
            (408, "{}".into()),
            (500, "{}".into()),
        ] {
            let (_dir, paths, mut store, ids) = fixture();
            let initial = pending();
            let (c, m) = seed(&paths, &mut store, &ids[0], &initial);
            let (mock, http) = server(vec![(200, initial.to_string()), (code, body)]).await;
            let runner = OfflineRunner::new(None).unwrap();
            assert!(
                perform(
                    &runner,
                    &paths,
                    &ids[0],
                    &c,
                    &m,
                    &OfferMutation::Accept,
                    &mock,
                    &base(&mock)
                )
                .await
                .is_err()
            );
            assert_eq!(http.await.unwrap().len(), 2);
            assert_eq!(status(&store, &c), "unknown");
            let t = super::super::thread(&paths, &c).unwrap();
            let conv = super::super::conversations(&paths).unwrap().remove(0);
            assert!(offer_details(&t.messages[0], &conv).unwrap().actions.is_empty());
            assert!(
                perform(
                    &runner,
                    &paths,
                    &ids[0],
                    &c,
                    &m,
                    &OfferMutation::Accept,
                    &mock,
                    &base(&mock)
                )
                .await
                .is_err()
            );
        }
    }
    #[tokio::test]
    async fn changed_identity_or_processed_state_never_mutates() {
        for change in ["status", "transaction"] {
            let (_dir, paths, mut store, ids) = fixture();
            let initial = pending();
            let (c, m) = seed(&paths, &mut store, &ids[0], &initial);
            let mut fresh = initial.clone();
            match change {
                "status" => fresh["messages"][0]["data"]["entity"]["status"] = json!(30),
                _ => fresh["messages"][0]["data"]["entity"]["transaction_id"] = json!(2002),
            };
            let (mock, http) = server(vec![(200, fresh.to_string())]).await;
            assert!(
                perform(
                    &OfflineRunner::new(None).unwrap(),
                    &paths,
                    &ids[0],
                    &c,
                    &m,
                    &OfferMutation::Accept,
                    &mock,
                    &base(&mock)
                )
                .await
                .is_err()
            );
            assert_eq!(http.await.unwrap().len(), 1);
        }
    }
    #[tokio::test]
    async fn wrong_account_or_phone_ownership_never_sends() {
        let (_dir, paths, mut store, ids) = fixture();
        let (c, m) = seed(&paths, &mut store, &ids[0], &pending());
        let (mock, http) = server(vec![]).await;
        let runner = OfflineRunner::new(None).unwrap();
        assert!(
            perform(
                &runner,
                &paths,
                &ids[1],
                &c,
                &m,
                &OfferMutation::Accept,
                &mock,
                &base(&mock)
            )
            .await
            .is_err()
        );
        let phone = store.backups(&ids[0]).unwrap()[0].device_id;
        store
            .set_token_source(&ids[0], rv_core::workspace::TokenSource::Phone(Some(phone)))
            .unwrap();
        assert!(
            perform(
                &runner,
                &paths,
                &ids[0],
                &c,
                &m,
                &OfferMutation::Accept,
                &mock,
                &base(&mock)
            )
            .await
            .is_err()
        );
        assert_eq!(http.await.unwrap().len(), 0);
    }
    #[tokio::test]
    async fn ownership_or_archive_changes_during_prefetch_block_mutation() {
        for archive in [false, true] {
            let (_dir, paths, mut store, ids) = fixture();
            let initial = pending();
            let (c, m) = seed(&paths, &mut store, &ids[0], &initial);
            let phone = store.backups(&ids[0]).unwrap()[0].device_id;
            let changed_paths = paths.clone();
            let changed_id = ids[0].clone();
            let (mock, http) = super::super::tests::server_with_hook(
                vec![(200, initial.to_string())],
                Some(Box::new(move |_| {
                    let mut store = WorkspaceStore::open(&changed_paths).unwrap();
                    if archive {
                        let mut app = store.load(&changed_id).unwrap();
                        app.archived = true;
                        store.save(&app).unwrap();
                    } else {
                        store
                            .set_token_source(
                                &changed_id,
                                rv_core::workspace::TokenSource::Phone(Some(phone)),
                            )
                            .unwrap();
                    }
                })),
            )
            .await;
            assert!(
                perform(
                    &OfflineRunner::new(None).unwrap(),
                    &paths,
                    &ids[0],
                    &c,
                    &m,
                    &OfferMutation::Accept,
                    &mock,
                    &base(&mock)
                )
                .await
                .is_err()
            );
            assert_eq!(http.await.unwrap().len(), 1);
        }
    }
    #[tokio::test]
    async fn definite_rejection_is_retryable_but_never_auto_retried() {
        let (_dir, paths, mut store, ids) = fixture();
        let initial = pending();
        let (c, m) = seed(&paths, &mut store, &ids[0], &initial);
        let (mock, http) = server(vec![
            (200, initial.to_string()),
            (422, json!({"code":100,"message":"invalid"}).to_string()),
        ])
        .await;
        let runner = OfflineRunner::new(None).unwrap();
        assert!(
            perform(
                &runner,
                &paths,
                &ids[0],
                &c,
                &m,
                &OfferMutation::Accept,
                &mock,
                &base(&mock)
            )
            .await
            .is_err()
        );
        assert_eq!(http.await.unwrap().len(), 2);
        assert_eq!(status(&store, &c), "failed");
        let t = super::super::thread(&paths, &c).unwrap();
        let conv = super::super::conversations(&paths).unwrap().remove(0);
        assert!(
            !offer_details(&t.messages[0], &conv)
                .unwrap()
                .actions
                .is_empty()
        );
    }
    #[tokio::test]
    async fn successful_receipt_without_observed_update_is_not_confirmation() {
        for mutation in [OfferMutation::Accept, OfferMutation::Counter("450".into())] {
            let (_dir, paths, mut store, ids) = fixture();
            let initial = pending();
            let (c, m) = seed(&paths, &mut store, &ids[0], &initial);
            let (mock, http) = server(vec![
                (200, initial.to_string()),
                (200, "{\"code\":0}".into()),
                (200, initial.to_string()),
            ])
            .await;
            let error = perform(
                &OfflineRunner::new(None).unwrap(),
                &paths,
                &ids[0],
                &c,
                &m,
                &mutation,
                &mock,
                &base(&mock),
            )
            .await
            .unwrap_err();
            assert!(error.contains("状态待确认"));
            assert_eq!(http.await.unwrap().len(), 3);
            assert_eq!(status(&store, &c), "submitted");
        }
    }
    #[tokio::test]
    async fn real_strategy_requires_bound_proxy_before_any_offer_http() {
        let (_dir, paths, mut store, ids) = fixture();
        let (c, m) = seed(&paths, &mut store, &ids[0], &pending());
        let error = perform(
            &OfflineRunner::new(None).unwrap(),
            &paths,
            &ids[0],
            &c,
            &m,
            &OfferMutation::Accept,
            &super::super::vinted::VintedChat,
            "http://127.0.0.1:1/api/v2",
        )
        .await
        .unwrap_err();
        assert!(error.contains("代理"));
    }
    #[tokio::test]
    async fn connection_refused_before_offer_send_restores_retry_without_unknown_lock() {
        let (_dir,paths,mut store,ids)=fixture();
        let initial=pending();let (c,m)=seed(&paths,&mut store,&ids[0],&initial);
        let (mock,http)=server(vec![(200,initial.to_string())]).await;
        let closed=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base=format!("http://{}/api/v2",closed.local_addr().unwrap());drop(closed);
        assert!(perform(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&c,&m,&OfferMutation::Accept,&mock,&base).await.is_err());
        assert_eq!(http.await.unwrap().len(),1);
        assert_eq!(status(&store,&c),"failed");
        let t=super::super::thread(&paths,&c).unwrap();let conv=super::super::conversations(&paths).unwrap().remove(0);
        assert!(offer_details(&t.messages[0],&conv).unwrap().actions.contains(&OfferAction::Accept));
    }
    #[tokio::test]
    async fn recovery_reads_only_and_unlocks_old_pending_accept_but_preserves_ambiguous_reads() {
        for (response,current) in [(10,true),(20,true),(30,true),(10,false),(500,true)] {
            let (_dir,paths,mut store,ids)=fixture();let initial=pending();
            let (c,m)=seed(&paths,&mut store,&ids[0],&initial);
            let remote=super::super::thread(&paths,&c).unwrap().messages[0].remote_id.clone().unwrap();
            store.business_transaction(|db| {db.execute("INSERT INTO chat_offer_actions(conversation_id,remote_message_id,action,status,updated_at) VALUES(?1,?2,'接受出价','unknown',?3)",params![c,remote,super::super::service::now()-120])?;Ok(())}).unwrap();
            let mut reply=initial.clone();reply["messages"][0]["data"]["entity"]["status"]=json!(response);reply["messages"][0]["data"]["entity"]["current"]=json!(current);
            let (mock,http)=server(vec![(if response==500 {500}else{200},reply.to_string())]).await;
            let result=recover_perform(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&c,&m,&mock).await;
            let requests=http.await.unwrap();assert_eq!(requests.len(),1);assert!(requests[0].starts_with("GET "));
            if response==500 {assert!(result.is_err());assert_eq!(status(&store,&c),"unknown");}
            else if response==10 && current {assert_eq!(result.unwrap(),OfferRecovery::Retryable);assert_eq!(status(&store,&c),"failed");}
            else {assert_eq!(result.unwrap(),OfferRecovery::Resolved);}
            if response!=500 && !current {
                let thread=super::super::thread(&paths,&c).unwrap();let conversation=super::super::conversations(&paths).unwrap().remove(0);
                let details=offer_details(&thread.messages[0],&conversation).unwrap();
                assert_eq!(details.status,"历史出价");assert!(details.actions.is_empty());
            }
        }
    }
    #[tokio::test]
    async fn fresh_pending_result_does_not_unlock_an_offer_too_soon() {
        let (_dir,paths,mut store,ids)=fixture();let initial=pending();let (c,m)=seed(&paths,&mut store,&ids[0],&initial);
        let remote=super::super::thread(&paths,&c).unwrap().messages[0].remote_id.clone().unwrap();
        store.business_transaction(|db| {db.execute("INSERT INTO chat_offer_actions(conversation_id,remote_message_id,action,status,updated_at) VALUES(?1,?2,'接受出价','unknown',?3)",params![c,remote,super::super::service::now()])?;Ok(())}).unwrap();
        let (mock,http)=server(vec![(200,initial.to_string())]).await;
        assert!(recover_perform(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&c,&m,&mock).await.is_err());
        assert_eq!(http.await.unwrap().len(),1);assert_eq!(status(&store,&c),"unknown");
    }

    #[tokio::test]
    async fn connection_lost_after_server_received_offer_stays_unknown() {
        use tokio::io::AsyncReadExt;
        let (_dir,paths,mut store,ids)=fixture();let initial=pending();let (c,m)=seed(&paths,&mut store,&ids[0],&initial);
        let (mock,http)=server(vec![(200,initial.to_string())]).await;
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base=format!("http://{}/api/v2",listener.local_addr().unwrap());
        let receiving=tokio::spawn(async move {
            let (mut socket,_)=listener.accept().await.unwrap();let mut request=Vec::new();
            loop {
                let mut buffer=[0u8;4096];let len=socket.read(&mut buffer).await.unwrap();assert!(len>0);
                request.extend_from_slice(&buffer[..len]);
                if request.windows(4).any(|part|part==b"\r\n\r\n") {break;}
            }
            assert!(String::from_utf8_lossy(&request).starts_with("PUT "));
            // The request arrived. Drop the connection without a response.
        });
        assert!(perform(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&c,&m,&OfferMutation::Accept,&mock,&base).await.is_err());
        receiving.await.unwrap();assert_eq!(http.await.unwrap().len(),1);
        assert_eq!(status(&store,&c),"unknown");
    }

    #[tokio::test]
    async fn recovery_does_not_overwrite_a_newer_attempt_or_its_message_snapshot() {
        let (_dir,paths,mut store,ids)=fixture();let initial=pending();let (c,m)=seed(&paths,&mut store,&ids[0],&initial);
        let remote=super::super::thread(&paths,&c).unwrap().messages[0].remote_id.clone().unwrap();let updated=super::super::service::now()-120;
        store.business_transaction(|db|{db.execute("INSERT INTO chat_offer_actions(conversation_id,remote_message_id,action,status,updated_at) VALUES(?1,?2,'接受出价','unknown',?3)",params![c,remote,updated])?;Ok(())}).unwrap();
        let mut accepted=initial.clone();accepted["messages"][0]["data"]["entity"]["status"]=json!(20);
        let changed_paths=paths.clone();let changed_key=c.clone();
        let (mock,http)=super::super::tests::server_with_hook(vec![(200,accepted.to_string())],Some(Box::new(move |_| {
            let mut store=WorkspaceStore::open(&changed_paths).unwrap();
            store.business_transaction(|db|{db.execute("UPDATE chat_offer_actions SET status='running',updated_at=?2 WHERE conversation_id=?1",params![changed_key,updated+1])?;Ok(())}).unwrap();
        }))).await;
        assert!(recover_perform(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&c,&m,&mock).await.is_err());
        assert_eq!(http.await.unwrap().len(),1);assert_eq!(status(&store,&c),"running");
        assert_eq!(super::super::thread(&paths,&c).unwrap().messages[0].payload["data"]["entity"]["status"],10);
    }

    #[tokio::test]
    async fn automatic_recovery_retries_reads_after_network_error_without_replaying_offer() {
        let (_dir,paths,mut store,ids)=fixture();let initial=pending();let (c,m)=seed(&paths,&mut store,&ids[0],&initial);
        let remote=super::super::thread(&paths,&c).unwrap().messages[0].remote_id.clone().unwrap();
        store.business_transaction(|db|{db.execute("INSERT INTO chat_offer_actions(conversation_id,remote_message_id,action,status,updated_at) VALUES(?1,?2,'接受出价','unknown',?3)",params![c,remote,super::super::service::now()-120])?;Ok(())}).unwrap();
        let (mock,http)=server(vec![(500,"{}".into()),(200,initial.to_string())]).await;
        let result=automatic::auto_recover(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&c,&m,&mock,&[0,0]).await.unwrap();
        assert_eq!(result,OfferRecovery::Retryable);assert_eq!(status(&store,&c),"failed");
        let requests=http.await.unwrap();assert_eq!(requests.len(),2);assert!(requests.iter().all(|request|request.starts_with("GET ")));
    }

}
