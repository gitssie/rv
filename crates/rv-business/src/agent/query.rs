use super::*;
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};

#[derive(Default, Clone)]
pub struct ListOptions {
    pub limit: usize,
    pub cursor: Option<String>,
    pub since: Option<String>,
    pub unread: bool,
    pub has_products: bool,
    pub all_shops: bool,
    pub incoming: bool,
    pub status: Option<String>,
    pub select: Option<String>,
}
pub(super) const ELIGIBLE_SHOP: &str = "a.archived=0 AND a.bundle_id='lt.manodrabuziai.fr' AND (EXISTS(SELECT 1 FROM app_auth h WHERE h.app_id=a.id) OR EXISTS(SELECT 1 FROM app_states s WHERE s.app_id=a.id)) AND NOT EXISTS(SELECT 1 FROM app_token_sources t WHERE t.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM app_execution e WHERE e.app_id=a.id AND e.mode<>'rv')";

pub(super) fn product_filter(
    db: &rusqlite::Connection,
    enabled: bool,
) -> std::result::Result<&'static str, StoreError> {
    if !enabled {
        return Ok("1");
    }
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='vinted_products')",
        [],
        |r| r.get(0),
    )?;
    Ok(if exists {
        "EXISTS(SELECT 1 FROM vinted_products p WHERE p.app_id=a.id AND json_extract(p.payload,'$._rv_deleted') IS NOT 1)"
    } else {
        "0"
    })
}

fn omit_nulls(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, value| !value.is_null());
            for value in fields.values_mut() {
                omit_nulls(value);
            }
        }
        Value::Array(items) => {
            for item in items {
                omit_nulls(item);
            }
        }
        _ => (),
    }
}

fn compact(data: &mut Value, command: &str, chat: Option<&str>, selected: Option<&str>) {
    let explicit = |field: &str| selected.is_some_and(|s| s.split(',').any(|f| f == field));
    let items: Vec<_> = match data {
        Value::Array(items) => items.iter_mut().collect(),
        value => vec![value],
    };
    for item in items {
        if selected.is_none() {
            omit_nulls(item);
        }
        let Some(fields) = item.as_object_mut() else {
            continue;
        };
        if command.starts_with("offers.") && selected.is_none() {
            for key in [
                "body",
                "body_truncated",
                "attachment_count",
                "kind",
                "direction",
            ] {
                fields.remove(key);
            }
        }
        if chat.is_some() && !explicit("chat_id") {
            fields.remove("chat_id");
        }
        if !explicit("kind")
            && let Some(kind) = fields.get_mut("kind")
        {
            let name = match kind.as_str() {
                Some("legacy_reply") => Some("text"),
                Some("legacy_offer" | "legacy_offer_request") => Some("offer"),
                Some("legacy_action") => Some("action"),
                Some("legacy_status") => Some("status"),
                _ => None,
            };
            if let Some(name) = name {
                *kind = json!(name);
            }
        }
        fields.retain(|key, value| {
            explicit(key)
                || (!value.is_null()
                    && !(key.ends_with("_truncated") && value == false)
                    && !(key == "attachment_count" && value == 0))
        });
    }
}

fn batch_names(db: &rusqlite::Connection, data: &Value, meta: &mut Value) -> Result<()> {
    let ids = data
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["shop_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if ids.is_empty() {
        return Ok(());
    }
    let ids = json!(ids).to_string();
    let mut q = db
        .prepare(
            "SELECT id,metadata FROM app_instances WHERE id IN (SELECT value FROM json_each(?1))",
        )
        .map_err(StoreError::from)?;
    let rows = q
        .query_map([ids], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(StoreError::from)?;
    let mut names = serde_json::Map::new();
    for row in rows {
        let (id, raw) = row.map_err(StoreError::from)?;
        let metadata: Value = serde_json::from_str(&raw).unwrap_or_default();
        names.insert(
            id,
            json!(
                metadata["login"]
                    .as_str()
                    .or(metadata["user"]["login"].as_str())
                    .unwrap_or("Vinted")
            ),
        );
    }
    meta["shops"] = Value::Object(names);
    Ok(())
}

// Offset pages are only valid while their source revision and eligible shop set are unchanged.
// Reject concurrent edits rather than silently duplicating or skipping rows.
fn list_anchor(db: &rusqlite::Connection, filter: &str, shop: Option<&str>) -> Result<String> {
    let revision: i64 = db
        .query_row(
            "SELECT revision FROM agent_list_revision WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .map_err(StoreError::from)?;
    let mut q = db.prepare(&format!("SELECT a.id FROM app_instances a WHERE ({filter}) AND (?1 IS NULL OR a.id=?1) ORDER BY a.id")).map_err(StoreError::from)?;
    let mut hash = Sha256::new();
    hash.update(revision.to_le_bytes());
    for id in q
        .query_map([shop], |r| r.get::<_, String>(0))
        .map_err(StoreError::from)?
    {
        hash.update(id.map_err(StoreError::from)?.as_bytes());
        hash.update([0]);
    }
    Ok(format!("{:x}", hash.finalize()))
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
    let mut store = store(paths)?;
    let mut pending_cursors = Vec::new();
    let id = shop.map(app).transpose()?;
    if options.all_shops
        && (!matches!(command, "chats.list" | "messages.list" | "offers.list")
            || shop.is_some()
            || chat.is_some()
            || message.is_some())
    {
        return Err(ToolError::usage(
            "all-shops 仅用于跨店铺列表，不能同时指定 shop/chat/message",
        ));
    }
    if options.incoming && command != "messages.list" {
        return Err(ToolError::usage("incoming 仅用于 messages list"));
    }
    if command != "shops.list" && id.is_none() && !options.all_shops {
        return Err(ToolError::usage("缺少 shop"));
    }
    if (command.starts_with("messages.") || command == "offers.get")
        && chat.is_none()
        && !options.all_shops
    {
        return Err(ToolError::usage("缺少 chat"));
    }
    if matches!(command, "messages.get" | "offers.get") && message.is_none() {
        return Err(ToolError::usage("缺少 message"));
    }
    let response = store.business_read(|db| {
        // Result<ToolResponse, ToolError> is nested to preserve typed tool errors
        // while business_read owns the short SQLite read transaction.
        Ok((||->Result<Value> {
            let path=std::fs::canonicalize(&paths.database).map_err(StoreError::from)?;
            let epoch=format!("{}:{:x}",epoch(db)?,Sha256::digest(path.to_string_lossy().as_bytes()));
            let mut scope=format!("{command}|{}|{}|{}|{}",shop.unwrap_or(""),chat.unwrap_or(""),options.unread,options.status.as_deref().unwrap_or(""));
            if options.has_products { scope.push_str("|has-products"); }
            if options.all_shops { scope.push_str("|all-shops"); }
            if options.incoming { scope.push_str("|incoming"); }
            let products = product_filter(db, options.has_products).map_err(ToolError::from)?;
            let shop_filter = format!("{ELIGIBLE_SHOP} AND ({products})");
            let mut page=Cursor {version:1,epoch:epoch.clone(),scope:scope.clone(),kind:"page".into(),after:0,upper:0,anchor:String::new(),offset:0,limit};
            if let Some(raw)=&options.cursor {page=decode(db,raw,&epoch,&scope,"page")?;}
            if command != "messages.changes" {
                let anchor = list_anchor(db, &shop_filter, shop)?;
                if options.cursor.is_some() && page.anchor != anchor {
                    return Err(ToolError::new("cursor_stale", "列表在分页期间已改变，请重新查询首页", 5));
                }
                page.anchor = anchor;
            }
            let limit=page.limit;
            let offset=i64::try_from(page.offset).map_err(|_|ToolError::usage("游标超出范围"))?;
            let mut meta=json!({"source":"local","fetched_at":null,"has_more":false,"next_cursor":null});
            let mut data=match command {
                "shops.list"|"shops.get"=>{
                    let mut q=db.prepare(&format!("SELECT a.id,a.metadata FROM app_instances a WHERE (?1 IS NULL OR a.id=?1) AND ({shop_filter}) ORDER BY a.created_at,a.id LIMIT ?2 OFFSET ?3")).map_err(StoreError::from)?;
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
                    if let Some(id) = &id { require_shop(db,id)?; }
                    let mut q=db.prepare(&format!("SELECT c.data FROM chat_conversations c JOIN app_instances a ON a.id=c.app_id WHERE (?1 IS NULL OR c.app_id=?1) AND ({shop_filter}) AND (?2=0 OR c.unread=1) ORDER BY c.updated_at DESC,c.id LIMIT ?3 OFFSET ?4")).map_err(StoreError::from)?;
                    let raws=q.query_map(params![id.as_ref().map(AppId::as_str),options.unread,(limit+1) as i64,offset],|r|r.get::<_,String>(0)).map_err(StoreError::from)?.collect::<std::result::Result<Vec<_>,_>>().map_err(StoreError::from)?;
                    json!(raws.into_iter().map(|raw|->Result<Value> {
                        let c:crate::chat::Conversation=serde_json::from_str(&raw).map_err(StoreError::from)?;
                        let (preview,truncated)=preview(&c.preview,160);
                        let mut row = json!({"id":c.id,"title":c.title,"updated_at":c.updated_at,"unread":c.unread,"allow_reply":c.allow_reply,"preview":preview,"preview_truncated":truncated});
                        if options.all_shops { row["shop_id"] = json!(c.app_id.as_str()); }
                        Ok(row)
                    }).collect::<Result<Vec<_>>>()?)
                },
                "messages.list"|"messages.get"|"offers.get"|"offers.list"=>{
                    if let Some(id) = &id { require_shop(db,id)?; }
                    if let Some(chat)=chat {owned(db,id.as_ref().unwrap(),chat)?;}
                    let offer=command.starts_with("offers.");
                    let mut q=db.prepare(&format!("SELECT m.data,c.data,o.status FROM chat_messages m JOIN chat_conversations c ON c.id=m.conversation_id JOIN app_instances a ON a.id=c.app_id LEFT JOIN chat_offer_actions o ON o.conversation_id=m.conversation_id AND o.remote_message_id=m.remote_id WHERE (?1 IS NULL OR c.app_id=?1) AND ({shop_filter}) AND (?2 IS NULL OR c.id=?2) AND (?3 IS NULL OR m.id=?3 OR m.remote_id=(SELECT remote_key FROM agent_message_aliases WHERE chat_id=c.id AND alias=?3)) AND (?4=0 OR json_extract(m.data,'$.kind') IN ('legacy_offer','legacy_offer_request')) AND (?5 IS NULL OR CASE WHEN json_extract(m.data,'$.kind')='legacy_offer_request' THEN CASE json_extract(m.data,'$.payload.data.entity.status') WHEN 10 THEN 'pending' WHEN 20 THEN 'accepted' WHEN 30 THEN 'rejected' ELSE 'other' END ELSE 'other' END=?5) AND (?6=0 OR json_extract(m.data,'$.outgoing')=0) ORDER BY m.created_at DESC,m.id DESC LIMIT ?7 OFFSET ?8")).map_err(StoreError::from)?;
                    let rows=q.query_map(params![id.as_ref().map(AppId::as_str),chat,message,offer,options.status,options.incoming,(limit+1) as i64,offset],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).map_err(StoreError::from)?.collect::<std::result::Result<Vec<_>,_>>().map_err(StoreError::from)?;
                    let full=command.ends_with(".get");
                    let rows=rows.into_iter().map(|(raw,c,action)|->Result<Value> {
                        let m=serde_json::from_str(&raw).map_err(StoreError::from)?;
                        let c:crate::chat::Conversation=serde_json::from_str(&c).map_err(StoreError::from)?;
                        let mut view=message_view(&m,&c,action.as_deref(),full);
                        if options.all_shops { view["shop_id"] = json!(c.app_id.as_str()); }
                        if offer { view["buyer"] = json!(c.title); }
                        if full || offer {view["items"]=json!(c.items.iter().map(|item|json!({"title":item.title,"price":item.price})).collect::<Vec<_>>());}
                        Ok(view)
                    }).collect::<Result<Vec<_>>>()?;
                    if let Some(chat)=chat {
                        let at:Option<i64>=db.query_row("SELECT fetched_at FROM chat_detail_sync WHERE conversation_id=?1",[chat],|r|r.get(0)).optional().map_err(StoreError::from)?;
                        meta["fetched_at"]=json!(at);
                        if command == "messages.list" {
                        let checkpoint=Cursor {kind:"checkpoint".into(),scope:format!("changes|{}|{chat}",id.as_ref().unwrap().as_str()),after:boundary(db,chat)?,upper:boundary(db,chat)?,anchor:anchor(db,chat,boundary(db,chat)?)?,offset:0,..page.clone()};
                        meta["checkpoint"]=json!(encode(db,&checkpoint, &mut pending_cursors)?);
                        }
                    }
                    if full {rows.into_iter().next().ok_or_else(||ToolError::new("not_found","消息不存在或不属于指定会话",3))?}else{json!(rows)}
                },
                "messages.changes"=>{
                    let id=id.as_ref().unwrap();let chat=chat.unwrap();owned(db,id,chat)?;
                    let changes_scope=format!("changes|{}|{chat}",id.as_str());
                    let mut cursor=if let Some(raw)=&options.cursor {decode(db,raw,&epoch,&scope,"page")?}else{
                        let start=decode(db,options.since.as_deref().ok_or_else(||ToolError::usage("缺少 since"))?,&epoch,&changes_scope,"checkpoint")?;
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
                    if more {meta["next_cursor"]=json!(encode(db,&cursor, &mut pending_cursors)?);}else{
                        cursor.after=cursor.upper;cursor.scope=changes_scope;cursor.kind="checkpoint".into();
                        meta["checkpoint"]=json!(encode(db,&cursor, &mut pending_cursors)?);
                    }
                    let mut data=json!(data);compact(&mut data, command, Some(chat), options.select.as_deref());validate_select(command,options.select.as_deref())?;project(&mut data,options.select.as_deref())?;
                    return Ok(success(data,meta));
                },
                _=>return Err(ToolError::usage("未知查询命令")),
            };
            if let Some(rows)=data.as_array_mut() {
                let more=rows.len()>limit;rows.truncate(limit);meta["has_more"]=json!(more);
                if more {page.offset=page.offset.checked_add(limit).ok_or_else(||ToolError::usage("游标超出范围"))?;meta["next_cursor"]=json!(encode(db,&page, &mut pending_cursors)?);}
            }
            compact(&mut data, command, chat, options.select.as_deref());
            if options.all_shops { batch_names(db, &data, &mut meta)?; }
            validate_select(command,options.select.as_deref())?;project(&mut data,options.select.as_deref())?;
            Ok(success(data,meta))
        })())
    })??;
    if !pending_cursors.is_empty() {
        store.business_transaction(|db| {
            for (id, payload) in pending_cursors {
                db.execute(
                    "INSERT OR IGNORE INTO agent_cursors(id,payload) VALUES(?1,?2)",
                    params![id, payload],
                )?;
            }
            Ok(())
        })?;
    }
    Ok(response)
}
pub(super) fn require_shop(
    db: &rusqlite::Connection,
    id: &AppId,
) -> std::result::Result<(), StoreError> {
    db.query_row("SELECT a.id FROM app_instances a WHERE a.id=?1 AND a.archived=0 AND a.bundle_id='lt.manodrabuziai.fr' AND (EXISTS(SELECT 1 FROM app_auth h WHERE h.app_id=a.id) OR EXISTS(SELECT 1 FROM app_states s WHERE s.app_id=a.id)) AND NOT EXISTS(SELECT 1 FROM app_token_sources s WHERE s.app_id=a.id) AND NOT EXISTS(SELECT 1 FROM app_execution e WHERE e.app_id=a.id AND e.mode<>'rv')",[id.as_str()],|r|r.get::<_,String>(0))?;
    Ok(())
}
fn validate_select(command: &str, select: Option<&str>) -> Result<()> {
    let Some(select) = select else { return Ok(()) };
    let allowed = match command {
        "shops.list" => "id,name,unread_count",
        "shops.get" => "id,name,unread_count,credential_state,capabilities",
        "chats.list" => "id,shop_id,title,updated_at,unread,allow_reply,preview,preview_truncated",
        _ => {
            "id,shop_id,chat_id,kind,direction,created_at,body,body_truncated,attachment_count,offer,items,buyer"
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
