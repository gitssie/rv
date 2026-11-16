use super::*;
use rusqlite::{OptionalExtension, params};

pub async fn synchronize(paths: &StorePaths, shop: &str, chat: Option<&str>) -> Result<Value> {
    let id = app(shop)?;
    let store = store(paths)?;
    store.business_read(|db| {
        query::require_shop(db, &id)?;
        if let Some(chat) = chat {
            owned(db, &id, chat)?;
        }
        Ok(())
    })?;
    let result = if let Some(chat) = chat {
        crate::chat::sync::refresh_thread_tool(paths, &id, chat).await
    } else {
        crate::OfflineRunner::new(None)
            .map_err(|_| ToolError::new("client_unavailable", "无法创建业务客户端", 8))?
            .chat(paths, &id, crate::chat::Action::Inbox)
            .await
    };
    result.map_err(|_| {
        ToolError::new(
            "sync_failed",
            "同步未完成，保留本地缓存；请检查凭据、代理和平台状态",
            6,
        )
    })?;
    Ok(success(
        json!({"scope":if chat.is_some(){"thread"}else{"inbox"},"shop_id":shop,"chat_id":chat,"state":"completed"}),
        json!({"source":"remote","fetched_at":chrono::Utc::now().timestamp()}),
    ))
}

pub struct WriteInput<'a> {
    pub command: &'a str,
    pub shop: &'a str,
    pub chat: &'a str,
    pub message: Option<&'a str>,
    pub text: Option<&'a str>,
    pub amount: Option<&'a str>,
    pub currency: Option<&'a str>,
    pub request_id: &'a str,
}
pub async fn mutate(paths: &StorePaths, input: WriteInput<'_>) -> Result<Value> {
    let WriteInput {
        command,
        shop,
        chat,
        message,
        text,
        amount,
        currency,
        request_id,
    } = input;
    if request_id.is_empty() || request_id.len() > 128 || request_id.chars().any(char::is_control) {
        return Err(ToolError::usage(
            "request-id 必须为 1 至 128 字节且不含控制字符",
        ));
    }
    if command == "messages.send" && text.is_none_or(|s| s.trim().is_empty() || s.len() > 16384) {
        return Err(ToolError::usage("正文必须非空且不超过 16384 字节"));
    }
    if ![
        "messages.send",
        "offers.accept",
        "offers.reject",
        "offers.counter",
    ]
    .contains(&command)
    {
        return Err(ToolError::usage("未知写命令"));
    }
    if command.starts_with("offers.") && message.is_none() {
        return Err(ToolError::usage("缺少 message"));
    }
    let amount = if command == "offers.counter" {
        Some(
            crate::chat::normalize_offer_amount(
                amount.ok_or_else(|| ToolError::usage("缺少 amount"))?,
            )
            .map_err(|_| ToolError::usage("amount 必须为有效的正十进制金额"))?,
        )
    } else {
        None
    };
    if command == "offers.counter"
        && currency.is_none_or(|s| s.len() != 3 || !s.bytes().all(|b| b.is_ascii_uppercase()))
    {
        return Err(ToolError::usage("currency 必须为大写三字母币种"));
    }
    let id = app(shop)?;
    let mut store = store(paths)?;
    let args =
        json!({"chat":chat,"message":message,"text":text,"amount":amount,"currency":currency})
            .to_string();
    let new_id = uuid::Uuid::new_v4().to_string();
    let (operation_id,fresh)=store.business_transaction(|db| {
        // Idempotent lookup precedes new-action admission. A completed request
        // remains queryable even if the shop credentials subsequently change.
        let old:Option<(String,String,String)>=db.query_row("SELECT id,command,args FROM agent_operations WHERE app_id=?1 AND request_id=?2",params![id.as_str(),request_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((key,old_command,old_args))=old {
            if old_command!=command || old_args!=args {return Err(StoreError::Conflict);}
            return Ok((key,false));
        }
        query::require_shop(db,&id)?;
        let c=owned(db,&id,chat)?;
        if command=="messages.send" {
            if c.allow_reply!=Some(true) {return Err(StoreError::Conflict);}
            crate::chat::queue_message_in(db,&id,chat,text.unwrap(),&new_id,true)?;
        } else {
            let raw:String=db.query_row("SELECT data FROM chat_messages WHERE id=?1 AND conversation_id=?2",params![message,chat],|r|r.get(0))?;
            let m:crate::chat::Message=serde_json::from_str(&raw)?;
            let blocked:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM chat_offer_actions WHERE conversation_id=?1 AND remote_message_id=?2 AND status<>'failed')",params![chat,m.remote_id],|r|r.get(0))?;
            if blocked {return Err(StoreError::Conflict);}
            let details=crate::chat::offer_details(&m,&c).ok_or(StoreError::Conflict)?;
            let wanted=match command {"offers.accept"=>crate::chat::OfferAction::Accept,"offers.reject"=>crate::chat::OfferAction::Reject,_=>crate::chat::OfferAction::Counter};
            if !details.actions.contains(&wanted) {return Err(StoreError::Conflict);}
            if command=="offers.counter" && m.payload["data"]["entity"]["price"]["currency_code"].as_str()!=currency {return Err(StoreError::Conflict);}
        }
        db.execute("INSERT INTO agent_operations(id,app_id,request_id,command,args,chat_id,message_id,state,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![new_id,id.as_str(),request_id,command,args,chat,message,if command=="messages.send" {"queued"}else{"running"},chrono::Utc::now().timestamp()])?;
        Ok((new_id.clone(),true))
    }).map_err(|e|match e {StoreError::Conflict=>ToolError::new("request_or_state_conflict","请求参数冲突或当前对象不允许此动作，请查询原操作和最新上下文",5),other=>other.into()})?;
    if command == "messages.send" {
        // Re-entering the same still-queued intent may drive its existing row;
        // submitted/unknown/failed rows are never replayed.
        let pending = store.business_read(|db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_outbox WHERE id=?1 AND status='pending')",
                [&operation_id],
                |r| r.get::<_, bool>(0),
            )
            .map_err(Into::into)
        })?;
        if pending {
            let _ = crate::chat::sync::synchronize(
                paths.clone(),
                id.clone(),
                crate::chat::sync::ChatSync::SendPending(chat.to_owned()),
            )
            .await;
        }
    } else if fresh {
        let mutation = match command {
            "offers.accept" => crate::chat::OfferMutation::Accept,
            "offers.reject" => crate::chat::OfferMutation::Reject,
            _ => crate::chat::OfferMutation::Counter(amount.unwrap()),
        };
        let result = crate::chat::apply_tool(
            paths.clone(),
            id.clone(),
            chat.to_owned(),
            message.unwrap().to_owned(),
            mutation,
            operation_id.clone(),
        )
        .await;
        store.business_transaction(|db| {
                match result {
                    Ok(crate::chat::OfferSubmission::Submitted)=>{db.execute("UPDATE agent_operations SET state='confirmed' WHERE id=?1",[&operation_id])?;},
                    Ok(crate::chat::OfferSubmission::Recovering)=>{db.execute("UPDATE agent_operations SET state='failed' WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM chat_offer_actions WHERE agent_operation_id=?1)",[&operation_id])?;},
                    Err(_)=>{db.execute("UPDATE agent_operations SET state='failed' WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM chat_offer_actions WHERE agent_operation_id=?1)",[&operation_id])?;},
                }
                Ok(())
            })?;
    }
    let result = operation(paths, shop, &operation_id)?;
    match result["data"]["state"].as_str() {
        Some("unknown") => {
            let mut e = ToolError::new(
                "operation_unknown",
                "请求结果待确认，请查询原操作，勿重新提交",
                7,
            );
            e.operation_id = Some(operation_id);
            e.next_action = "query_operation";
            Err(e)
        }
        Some("failed") => {
            let mut e = ToolError::new(
                "operation_failed",
                "原业务流程明确未完成此操作，请读取最新上下文",
                6,
            );
            e.operation_id = Some(operation_id);
            e.next_action = "refresh_context";
            Err(e)
        }
        _ => Ok(result),
    }
}

pub fn operation(paths: &StorePaths, shop: &str, key: &str) -> Result<Value> {
    let id = app(shop)?;
    let store = store(paths)?;
    let data=store.business_read(|db| {
        let (command,chat,message,mut state,created):(String,String,Option<String>,String,i64)=db.query_row("SELECT command,chat_id,message_id,state,created_at FROM agent_operations WHERE id=?1 AND app_id=?2",params![key,id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
        if command=="messages.send" && !matches!(state.as_str(),"confirmed"|"failed") {
            let pending:Option<(String,Option<i64>)>=db.query_row("SELECT status,started_at FROM chat_outbox WHERE id=?1",[key],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
            state=match pending.as_ref().map(|(s,_)|s.as_str()) {Some("pending")=>"queued",Some("sending")=>if chrono::Utc::now().timestamp()-pending.as_ref().and_then(|(_,at)|*at).unwrap_or(created)>90 {"unknown"}else{"running"},Some("submitted")=>"submitted",Some("failed")=>"failed",Some("cancelled") if state!="unknown"=>"failed",_=>"unknown"}.into();
        }
        if command.starts_with("offers.") {
            if let Some(message)=&message {
                let current:Option<i64>=db.query_row("SELECT json_extract(data,'$.payload.data.entity.status') FROM chat_messages WHERE id=?1 AND conversation_id=?2",params![message,chat],|r|r.get(0)).optional()?.flatten();
                let bound:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM chat_offer_actions WHERE agent_operation_id=?1)",[key],|r|r.get(0))?;
                if bound && matches!(state.as_str(),"running"|"submitted"|"unknown") && ((command=="offers.accept" && current==Some(20)) || (command=="offers.reject" && current==Some(30))) {state="confirmed".into();}
            }
            if state=="running" && chrono::Utc::now().timestamp()-created>90 {state="unknown".into();}
        }
        Ok(json!({"id":key,"shop_id":shop,"chat_id":chat,"message_id":message,"command":command,"state":state,"next_action":if state=="queued" {"retry_same_request"}else if state=="unknown" || state=="submitted" || state=="running" {"query_operation"}else{"none"}}))
    })?;
    Ok(success(data, json!({"source":"local"})))
}
