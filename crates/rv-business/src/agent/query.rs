use super::*;
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

#[derive(Default, Clone)]
pub struct ListOptions {
    pub limit: usize,
    pub cursor: Option<String>,
    pub since: Option<String>,
    pub unread: bool,
    pub status: Option<String>,
    pub select: Option<String>,
}
fn epoch(db: &rusqlite::Connection) -> std::result::Result<String, StoreError> {
    db.query_row(
        "SELECT epoch FROM agent_tool_meta WHERE singleton=1",
        [],
        |r| r.get(0),
    )
    .map_err(Into::into)
}
fn boundary(db: &rusqlite::Connection, chat: &str) -> std::result::Result<i64, StoreError> {
    db.query_row(
        "SELECT COALESCE(MAX(seq),0) FROM agent_message_changes WHERE chat_id=?1",
        [chat],
        |r| r.get(0),
    )
    .map_err(Into::into)
}
fn anchor(
    db: &rusqlite::Connection,
    chat: &str,
    seq: i64,
) -> std::result::Result<String, StoreError> {
    if seq == 0 {
        return Ok(String::new());
    }
    let hash: String = db.query_row(
        "SELECT chain_hash FROM agent_message_changes WHERE chat_id=?1 AND seq=?2",
        params![chat, seq],
        |r| r.get(0),
    )?;
    Ok(hash)
}
fn project(data: &mut Value, select: Option<&str>) -> Result<()> {
    let Some(select) = select else { return Ok(()) };
    let fields = select.split(',').collect::<Vec<_>>();
    if fields.is_empty() || fields.iter().any(|s| s.is_empty()) {
        return Err(ToolError::usage("select 必须为非空字段列表"));
    }
    let items = if let Value::Array(items) = data {
        items.iter_mut().collect::<Vec<_>>()
    } else {
        vec![data]
    };
    // Validate against the same tool shape even for empty lists at the caller.
    for item in items {
        let Some(object) = item.as_object_mut() else {
            return Err(ToolError::usage("结果不支持 select"));
        };
        if fields.iter().any(|field| !object.contains_key(*field)) {
            return Err(ToolError::usage("select 包含该工具未提供的字段"));
        }
        object.retain(|key, _| fields.contains(&key.as_str()) || key.ends_with("_truncated"));
    }
    Ok(())
}
pub fn query(
    paths: &StorePaths,
    command: &str,
    shop: Option<&str>,
    chat: Option<&str>,
    message: Option<&str>,
    options: &ListOptions,
) -> Result<Value> {
    let limit = if options.limit == 0 {
        20
    } else {
        options.limit
    };
    if limit > 100 {
        return Err(ToolError::usage("limit 必须在 1 到 100 之间"));
    }
    if let Some(status) = &options.status
        && !["pending", "accepted", "rejected", "other"].contains(&status.as_str())
    {
        return Err(ToolError::usage(
            "status 必须是 pending、accepted、rejected 或 other",
        ));
    }
    let store = store(paths)?;
    let id = shop.map(app).transpose()?;
    if command != "shops.list" && id.is_none() {
        return Err(ToolError::usage("缺少 shop"));
    }
    if (command.starts_with("messages.") || command == "offers.get") && chat.is_none() {
        return Err(ToolError::usage("缺少 chat"));
    }
    if matches!(command, "messages.get" | "offers.get") && message.is_none() {
        return Err(ToolError::usage("缺少 message"));
    }
    store.business_read(|db| {
        // Result<ToolResponse, ToolError> is nested to preserve typed tool errors
        // while business_read owns the short SQLite read transaction.
        Ok((||->Result<Value> {
            let path=std::fs::canonicalize(&paths.database).map_err(StoreError::from)?;
            let epoch=format!("{}:{:x}",epoch(db)?,Sha256::digest(path.to_string_lossy().as_bytes()));
            let scope=format!("{command}|{}|{}|{}|{}",shop.unwrap_or(""),chat.unwrap_or(""),options.unread,options.status.as_deref().unwrap_or(""));
            let mut page=Cursor {version:1,epoch:epoch.clone(),scope:scope.clone(),kind:"page".into(),after:0,upper:0,anchor:String::new(),offset:0,limit};
            if let Some(raw)=&options.cursor {page=decode(raw,&epoch,&scope,"page")?;}
            let limit=page.limit;
            let offset=i64::try_from(page.offset).map_err(|_|ToolError::usage("游标超出范围"))?;
            let mut meta=json!({"source":"local","fetched_at":null,"has_more":false,"next_cursor":null});
            let mut data=match command {
                "shops.list"|"shops.get"=>{
                    let mut q=db.prepare("SELECT a.id,a.metadata FROM app_instances a WHERE a.archived=0 AND a.bundle_id='lt.manodrabuziai.fr' AND (?1 IS NULL OR a.id=?1) AND (EXISTS(SELECT 1 FROM app_auth h WHERE h.app_id=a.id) OR EXISTS(SELECT 1 FROM app_states s WHERE s.app_id=a.id)) AND NOT EXISTS(SELECT 1 FROM app_token_sources t WHERE t.app_id=a.id) ORDER BY a.created_at,a.id LIMIT ?2 OFFSET ?3").map_err(StoreError::from)?;
                    let rows=q.query_map(params![id.as_ref().map(AppId::as_str),(limit+1) as i64,offset],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).map_err(StoreError::from)?.collect::<std::result::Result<Vec<_>,_>>().map_err(StoreError::from)?;
                    let rows=rows.into_iter().map(|(id,raw)| {
                        let m:Value=serde_json::from_str(&raw).unwrap_or_default();
                        json!({"id":id,"name":m["login"].as_str().or(m["user"]["login"].as_str()).unwrap_or("Vinted"),"unread_count":m["unread_count"].as_u64()})
                    }).collect::<Vec<_>>();
                    if command=="shops.get" {
                        let mut row=rows.into_iter().next().ok_or_else(||ToolError::new("not_found","店铺不在 RV 可用店铺集合中",3))?;
                        let auth=store.auth(id.as_ref().unwrap())?;
                        row["credential_state"]=json!(match auth {None=>"missing",Some(auth) if auth.access_token_rejected()=>"rejected",Some(auth) if auth.access_token_expired_at(chrono::Utc::now().timestamp())=>"expired",Some(_)=>"cached"});
                        row["capabilities"]=json!(["chat","offers"]);
                        row
                    }else{json!(rows)}
                },
                "chats.list"=>{
                    require_shop(db,id.as_ref().unwrap())?;
                    let mut q=db.prepare("SELECT c.data FROM chat_conversations c WHERE c.app_id=?1 AND (?2=0 OR c.unread=1) ORDER BY c.updated_at DESC,c.id LIMIT ?3 OFFSET ?4").map_err(StoreError::from)?;
                    let raws=q.query_map(params![id.as_ref().unwrap().as_str(),options.unread,(limit+1) as i64,offset],|r|r.get::<_,String>(0)).map_err(StoreError::from)?.collect::<std::result::Result<Vec<_>,_>>().map_err(StoreError::from)?;
                    json!(raws.into_iter().map(|raw|->Result<Value> {
                        let c:crate::chat::Conversation=serde_json::from_str(&raw).map_err(StoreError::from)?;
                        let (preview,truncated)=preview(&c.preview,160);
                        Ok(json!({"id":c.id,"title":c.title,"updated_at":c.updated_at,"unread":c.unread,"allow_reply":c.allow_reply,"preview":preview,"preview_truncated":truncated}))
                    }).collect::<Result<Vec<_>>>()?)
                },
                "messages.list"|"messages.get"|"offers.get"|"offers.list"=>{
                    let id=id.as_ref().unwrap();require_shop(db,id)?;
                    if let Some(chat)=chat {owned(db,id,chat)?;}
                    let offer=command.starts_with("offers.");
                    let mut q=db.prepare("SELECT m.data,c.data,a.status FROM chat_messages m JOIN chat_conversations c ON c.id=m.conversation_id LEFT JOIN chat_offer_actions a ON a.conversation_id=m.conversation_id AND a.remote_message_id=m.remote_id WHERE c.app_id=?1 AND (?2 IS NULL OR c.id=?2) AND (?3 IS NULL OR m.id=?3 OR m.remote_id=(SELECT remote_key FROM agent_message_aliases WHERE chat_id=c.id AND alias=?3)) AND (?4=0 OR json_extract(m.data,'$.kind') IN ('legacy_offer','legacy_offer_request')) AND (?5 IS NULL OR CASE WHEN json_extract(m.data,'$.kind')='legacy_offer_request' THEN CASE json_extract(m.data,'$.payload.data.entity.status') WHEN 10 THEN 'pending' WHEN 20 THEN 'accepted' WHEN 30 THEN 'rejected' ELSE 'other' END ELSE 'other' END=?5) ORDER BY m.created_at DESC,m.id DESC LIMIT ?6 OFFSET ?7").map_err(StoreError::from)?;
                    let rows=q.query_map(params![id.as_str(),chat,message,offer,options.status,(limit+1) as i64,offset],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).map_err(StoreError::from)?.collect::<std::result::Result<Vec<_>,_>>().map_err(StoreError::from)?;
                    let full=command.ends_with(".get");
                    let rows=rows.into_iter().map(|(raw,c,action)|->Result<Value> {
                        let m=serde_json::from_str(&raw).map_err(StoreError::from)?;
                        let c:crate::chat::Conversation=serde_json::from_str(&c).map_err(StoreError::from)?;
                        let mut view=message_view(&m,&c,action.as_deref(),full);
                        if full {view["items"]=json!(c.items.iter().map(|item|json!({"title":item.title,"price":item.price})).collect::<Vec<_>>());}
                        Ok(view)
                    }).collect::<Result<Vec<_>>>()?;
                    if let Some(chat)=chat {
                        let at:Option<i64>=db.query_row("SELECT fetched_at FROM chat_detail_sync WHERE conversation_id=?1",[chat],|r|r.get(0)).optional().map_err(StoreError::from)?;
                        meta["fetched_at"]=json!(at);
                        let checkpoint=Cursor {kind:"checkpoint".into(),scope:format!("changes|{}|{chat}",id.as_str()),after:boundary(db,chat)?,upper:boundary(db,chat)?,anchor:anchor(db,chat,boundary(db,chat)?)?,offset:0,..page.clone()};
                        meta["checkpoint"]=json!(encode(&checkpoint)?);
                    }
                    if full {rows.into_iter().next().ok_or_else(||ToolError::new("not_found","消息不存在或不属于指定会话",3))?}else{json!(rows)}
                },
                "messages.changes"=>{
                    let id=id.as_ref().unwrap();let chat=chat.unwrap();owned(db,id,chat)?;
                    let changes_scope=format!("changes|{}|{chat}",id.as_str());
                    let mut cursor=if let Some(raw)=&options.cursor {decode(raw,&epoch,&scope,"page")?}else{
                        let start=decode(options.since.as_deref().ok_or_else(||ToolError::usage("缺少 since"))?,&epoch,&changes_scope,"checkpoint")?;
                        if start.after>boundary(db,chat)? || start.anchor!=anchor(db,chat,start.after)? {return Err(ToolError::usage("游标对应的数据已回退或改变，请重新查询基线"));}
                        Cursor {after:start.after,upper:boundary(db,chat)?,anchor:anchor(db,chat,boundary(db,chat)?)?,..page.clone()}
                    };
                    if cursor.upper>boundary(db,chat)? || cursor.anchor!=anchor(db,chat,cursor.upper)? {return Err(ToolError::usage("增量分页快照已失效，请重新查询基线"));}
                    let mut q=db.prepare("SELECT x.seq,x.view FROM agent_message_changes x WHERE x.chat_id=?1 AND x.seq>?2 AND x.seq<=?3 AND NOT EXISTS(SELECT 1 FROM agent_message_changes n WHERE n.chat_id=x.chat_id AND n.message_key=x.message_key AND n.seq>x.seq AND n.seq<=?3) ORDER BY x.seq LIMIT ?4").map_err(StoreError::from)?;
                    let rows=q.query_map(params![chat,cursor.after,cursor.upper,(cursor.limit+1) as i64],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).map_err(StoreError::from)?.collect::<std::result::Result<Vec<_>,_>>().map_err(StoreError::from)?;
                    let more=rows.len()>cursor.limit;
                    let mut data=Vec::new();
                    for (seq,raw) in rows.into_iter().take(cursor.limit) {
                        cursor.after=seq;
                        let mut view:Value=serde_json::from_str(&raw).map_err(StoreError::from)?;
                        let (body,truncated)=preview(view["body"].as_str().unwrap_or(""),280);
                        view["body"]=json!(body);view["body_truncated"]=json!(truncated || view["body_truncated"]==true);
                        data.push(view);
                    }
                    meta["has_more"]=json!(more);
                    if more {meta["next_cursor"]=json!(encode(&cursor)?);}else{
                        cursor.after=cursor.upper;cursor.scope=changes_scope;cursor.kind="checkpoint".into();
                        meta["checkpoint"]=json!(encode(&cursor)?);
                    }
                    let mut data=json!(data);validate_select(command,options.select.as_deref())?;project(&mut data,options.select.as_deref())?;
                    return Ok(success(data,meta));
                },
                _=>return Err(ToolError::usage("未知查询命令")),
            };
            if let Some(rows)=data.as_array_mut() {
                let more=rows.len()>limit;rows.truncate(limit);meta["has_more"]=json!(more);
                if more {page.offset=page.offset.checked_add(limit).ok_or_else(||ToolError::usage("游标超出范围"))?;meta["next_cursor"]=json!(encode(&page)?);}
            }
            validate_select(command,options.select.as_deref())?;project(&mut data,options.select.as_deref())?;
            Ok(success(data,meta))
        })())
    })?
}
pub(super) fn require_shop(
    db: &rusqlite::Connection,
    id: &AppId,
) -> std::result::Result<(), StoreError> {
    db.query_row("SELECT a.id FROM app_instances a WHERE a.id=?1 AND a.archived=0 AND a.bundle_id='lt.manodrabuziai.fr' AND (EXISTS(SELECT 1 FROM app_auth h WHERE h.app_id=a.id) OR EXISTS(SELECT 1 FROM app_states s WHERE s.app_id=a.id)) AND NOT EXISTS(SELECT 1 FROM app_token_sources s WHERE s.app_id=a.id)",[id.as_str()],|r|r.get::<_,String>(0))?;
    Ok(())
}
fn validate_select(command: &str, select: Option<&str>) -> Result<()> {
    let Some(select) = select else { return Ok(()) };
    let allowed = match command {
        "shops.list" => "id,name,unread_count",
        "shops.get" => "id,name,unread_count,credential_state,capabilities",
        "chats.list" => "id,title,updated_at,unread,allow_reply,preview,preview_truncated",
        _ => {
            "id,chat_id,kind,direction,created_at,body,body_truncated,attachment_count,offer,items"
        }
    };
    if select
        .split(',')
        .any(|s| s.is_empty() || !allowed.split(',').any(|a| a == s))
    {
        return Err(ToolError::usage("select 包含该工具未提供的字段"));
    }
    Ok(())
}
