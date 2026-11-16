//! Conversation-scoped read intent and successful incoming-message receipts.
use super::*;
use rusqlite::{Connection, params};
use rv_core::{StoreError,StorePaths,workspace::{AppId,WorkspaceStore}};

pub(super) fn migrate(db:&Connection)->Result<(),StoreError> {
    // Preserve old pending intents; already-read caches do not need another POST.
    db.execute_batch("INSERT OR IGNORE INTO chat_read_targets(conversation_id,remote_message_id) SELECT r.conversation_id,m.remote_id FROM chat_read_requests r JOIN chat_messages m ON m.conversation_id=r.conversation_id WHERE json_extract(m.data,'$.outgoing')=0 AND json_extract(m.data,'$.kind')!='legacy_action' AND m.remote_id IS NOT NULL;
        DELETE FROM chat_read_requests WHERE NOT EXISTS(SELECT 1 FROM chat_read_targets t WHERE t.conversation_id=chat_read_requests.conversation_id);
        INSERT OR IGNORE INTO chat_read_receipts(conversation_id,remote_message_id) SELECT m.conversation_id,m.remote_id FROM chat_messages m JOIN chat_conversations c ON c.id=m.conversation_id WHERE c.unread=0 AND json_extract(m.data,'$.outgoing')=0 AND json_extract(m.data,'$.kind')!='legacy_action' AND m.remote_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM chat_read_requests r WHERE r.conversation_id=c.id);
        DELETE FROM tasks WHERE kind='chat_read';")?;
    Ok(())
}
pub(super) fn progress_ids(payload:&Value,own:Option<&str>)->std::collections::BTreeSet<String> {
    if let Some(ids)=payload["_rv_read_progress"].as_array() {return ids.iter().filter_map(|id|id.as_str().map(str::to_owned)).collect();}
    let messages:Vec<&Value>=if let Some(messages)=payload["messages"].as_array() {messages.iter().collect()} else {payload.get("last_message").into_iter().collect()};
    messages.into_iter().filter_map(|message| {
        let sender=message["sender_id"].as_str().map(str::to_owned).or_else(||message["sender_id"].as_u64().map(|n|n.to_string()));
        if message["message_type"].as_str()==Some("legacy_action") || (own.is_some() && sender.as_deref()==own) {return None;}
        super::identity::remote_id(message).ok()
    }).collect()
}
pub(super) fn request(paths:&StorePaths,app:&AppId,key:&str)->Result<bool,String> {
    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    store.business_transaction(|db| {
        let version:i64=db.query_row("SELECT version FROM chat_schema WHERE singleton=1",[],|r|r.get(0))?;
        if version!=9 {super::repository::schema(db)?;}
        let (unread,data,metadata):(bool,String,String)=db.query_row("SELECT c.unread,c.data,a.metadata FROM chat_conversations c JOIN app_instances a ON a.id=c.app_id WHERE c.id=?1 AND c.app_id=?2",params![key,app.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let conversation:Conversation=serde_json::from_str(&data)?;let metadata:Value=serde_json::from_str(&metadata)?;
        let own=metadata["user_id"].as_str().map(str::to_owned).or_else(||metadata["user_id"].as_u64().map(|n|n.to_string()));
        // Inbox may already know a new message while detail still uses its
        // 30-minute cache. It contributes to conversation progress as well.
        let payload_ids=progress_ids(&conversation.payload,own.as_deref());
        let mut q=db.prepare("SELECT remote_id FROM chat_messages WHERE conversation_id=?1 AND json_extract(data,'$.outgoing')=0 AND json_extract(data,'$.kind')!='legacy_action' AND remote_id IS NOT NULL")?;
        let mut candidates=q.query_map([key],|r|r.get::<_,String>(0))?.collect::<Result<std::collections::BTreeSet<_>,_>>()?;drop(q);candidates.extend(payload_ids.iter().cloned());
        let pending:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM chat_read_requests WHERE conversation_id=?1)",[key],|r|r.get(0))?;
        if !unread && !pending {
            for target in candidates {db.execute("INSERT OR IGNORE INTO chat_read_receipts VALUES(?1,?2)",params![key,target])?;}
            return Ok(false);
        }
        let mut added=false;
        if unread {
            let mut q=db.prepare("SELECT remote_message_id FROM chat_read_receipts WHERE conversation_id=?1 UNION SELECT remote_message_id FROM chat_read_targets WHERE conversation_id=?1")?;
            let known=q.query_map([key],|r|r.get::<_,String>(0))?.collect::<Result<std::collections::BTreeSet<_>,_>>()?;drop(q);
            let targets:Vec<_>=candidates.difference(&known).cloned().collect();
            if !targets.is_empty() {
                added=true;
                db.execute("INSERT INTO chat_read_requests(conversation_id,requested_at) VALUES(?1,?2) ON CONFLICT(conversation_id) DO UPDATE SET requested_at=excluded.requested_at",params![key,super::service::now()])?;
                for target in targets {db.execute("INSERT OR IGNORE INTO chat_read_targets VALUES(?1,?2)",params![key,target])?;}
            }
            // Never erase unknown inbox unread progress merely because cached
            // message rows happen to be covered.
            if added || (!payload_ids.is_empty() && payload_ids.is_subset(&known)) {
                db.execute("UPDATE chat_conversations SET unread=0,data=json_set(data,'$.unread',json('false')) WHERE id=?1 AND unread=1",[key])?;
            }
        }
        Ok(added)
    }).map_err(|e|e.to_string())
}
pub(super) fn snapshot(db:&Connection,app:&AppId,remote:&str)->Result<Vec<String>,StoreError> {
    let key=super::repository::key(db,app,remote)?;
    let mut q=db.prepare("SELECT remote_message_id FROM chat_read_targets WHERE conversation_id=?1 ORDER BY remote_message_id")?;
    Ok(q.query_map([key],|r|r.get(0))?.collect::<Result<Vec<_>,_>>()?)
}
pub(super) fn acknowledge(db:&Connection,app:&AppId,remote:&str,targets:&[String])->Result<(),StoreError> {
    let key=super::repository::key(db,app,remote)?;
    for target in targets {
        db.execute("INSERT OR IGNORE INTO chat_read_receipts VALUES(?1,?2)",params![key,target])?;
        db.execute("DELETE FROM chat_read_targets WHERE conversation_id=?1 AND remote_message_id=?2",params![key,target])?;
    }
    db.execute("DELETE FROM chat_read_requests WHERE conversation_id=?1 AND NOT EXISTS(SELECT 1 FROM chat_read_targets WHERE conversation_id=?1)",[&key])?;
    // request() already marked the observed conversation progress locally.
    // Do not clear a newer inbox unread flag that arrived during this POST.
    Ok(())
}
pub(super) fn covered(db:&Connection,key:&str,payload:&Value,own:Option<&str>)->Result<bool,StoreError> {
    let ids=progress_ids(payload,own);
    if ids.is_empty() {return Ok(false);}
    for remote in ids {
        let known:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM chat_read_receipts WHERE conversation_id=?1 AND remote_message_id=?2 UNION ALL SELECT 1 FROM chat_read_targets WHERE conversation_id=?1 AND remote_message_id=?2)",params![key,remote],|r|r.get(0))?;
        if !known {return Ok(false);}
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{fixture,detail,server,server_with_hook,REMOTE};
    fn incoming(id:u64,wrapper:&str)->Value {
        let mut reply=detail();reply["messages"][0]["sender_id"]=serde_json::json!("456");
        reply["messages"][0]["message_type"]=serde_json::json!("legacy_reply");reply["messages"][0]["id"]=serde_json::json!(wrapper);
        reply["messages"][0]["data"]=serde_json::json!({"entity":{"id":id,"body":"hello"}});reply
    }
    fn persist(store:&mut WorkspaceStore,id:&AppId,reply:&Value) {
        let batch=super::super::vinted::VintedChat.parse_detail(&store.load(id).unwrap(),REMOTE,reply).unwrap();
        store.business_transaction(|db|super::super::repository::persist_detail(db,id,&batch)).unwrap();
    }
    fn key(paths:&StorePaths)->String {super::super::conversations(paths).unwrap().remove(0).id}
    fn count(store:&WorkspaceStore,table:&str)->i64 {store.business_read(|db|db.query_row(&format!("SELECT count(*) FROM {table}"),[],|r|r.get(0)).map_err(Into::into)).unwrap()}
    #[tokio::test]
    async fn one_conversation_post_then_reentry_and_changed_wrappers_do_not_post() {
        let (_dir,paths,mut store,ids)=fixture();persist(&mut store,&ids[0],&incoming(42,"wrapper-one"));let key=key(&paths);
        assert!(request(&paths,&ids[0],&key).unwrap());assert!(!request(&paths,&ids[0],&key).unwrap());
        let (mock,http)=server(vec![(204,String::new())]).await;let runner=crate::OfflineRunner::new(None).unwrap();
        assert_eq!(super::super::sync::read_with(&runner,&paths,&ids[0],&key,&mock).await.unwrap(),1);
        let requests=http.await.unwrap();assert_eq!(requests.len(),1);assert!(requests[0].starts_with(&format!("POST /messaging/main/conversations/{REMOTE}/mark_as_read ")));
        assert_eq!(count(&store,"chat_read_requests"),0);assert_eq!(count(&store,"chat_read_receipts"),1);
        persist(&mut store,&ids[0],&incoming(42,"regenerated-wrapper"));
        assert!(!request(&paths,&ids[0],&key).unwrap());assert_eq!(super::super::sync::read_with(&runner,&paths,&ids[0],&key,&mock).await.unwrap(),0);
    }
    #[tokio::test]
    async fn a_new_message_with_the_same_timestamp_allows_one_more_conversation_post() {
        let (_dir,paths,mut store,ids)=fixture();persist(&mut store,&ids[0],&incoming(42,"first"));let key=key(&paths);
        let runner=crate::OfflineRunner::new(None).unwrap();
        for id in [42,43] {
            persist(&mut store,&ids[0],&incoming(id,"different-wrapper"));assert!(request(&paths,&ids[0],&key).unwrap());
            let (mock,http)=server(vec![(204,String::new())]).await;
            super::super::sync::read_with(&runner,&paths,&ids[0],&key,&mock).await.unwrap();assert_eq!(http.await.unwrap().len(),1);
        }
        assert_eq!(count(&store,"chat_read_receipts"),2);assert_eq!(count(&store,"chat_read_requests"),0);
    }
    #[tokio::test]
    async fn messages_arriving_during_post_keep_their_pending_conversation_progress() {
        let (_dir,paths,mut store,ids)=fixture();persist(&mut store,&ids[0],&incoming(42,"first"));let key=key(&paths);request(&paths,&ids[0],&key).unwrap();
        let changed_paths=paths.clone();let changed_id=ids[0].clone();let changed_key=key.clone();
        let (mock,http)=server_with_hook(vec![(204,String::new()),(204,String::new())],Some(Box::new(move |index| {
            if index==0 {
                let mut store=WorkspaceStore::open(&changed_paths).unwrap();persist(&mut store,&changed_id,&incoming(43,"new-during-read"));
                request(&changed_paths,&changed_id,&changed_key).unwrap();
            }
        }))).await;
        assert_eq!(super::super::sync::read_with(&crate::OfflineRunner::new(None).unwrap(),&paths,&ids[0],&key,&mock).await.unwrap(),2);
        assert_eq!(http.await.unwrap().len(),2);assert_eq!(count(&store,"chat_read_requests"),0);assert_eq!(count(&store,"chat_read_receipts"),2);
    }
    #[tokio::test]
    async fn failed_or_unconfirmed_post_keeps_intent_without_auto_retry() {
        for (status,body) in [(403,"{}"),(500,"{}"),(200,"{\"code\":99}")] {
            let (_dir,paths,mut store,ids)=fixture();persist(&mut store,&ids[0],&incoming(42,"first"));let key=key(&paths);request(&paths,&ids[0],&key).unwrap();
            let (mock,http)=server(vec![(status,body.into())]).await;
            assert!(super::super::sync::read_with(&crate::OfflineRunner::new(None).unwrap(),&paths,&ids[0],&key,&mock).await.is_err());
            assert_eq!(http.await.unwrap().len(),1);assert_eq!(count(&store,"chat_read_requests"),1);assert_eq!(count(&store,"chat_read_receipts"),0);
        }
    }
    #[test]
    fn outgoing_messages_do_not_create_read_intent_and_legacy_timer_is_removed() {
        let (_dir,paths,mut store,ids)=fixture();persist(&mut store,&ids[0],&detail());let key=key(&paths);
        assert!(!request(&paths,&ids[0],&key).unwrap());assert_eq!(count(&store,"chat_read_requests"),0);
        let legacy=rv_core::workspace::TaskSpec::new("chat_read","*/5 * * * * *");
        store.ensure_task(&ids[0],"chat_read",&legacy,None,0).unwrap();
        store.business_transaction(|db|{db.execute("UPDATE chat_schema SET version=6",[])?;super::super::repository::schema(db)}).unwrap();
        assert!(!store.tasks(&ids[0]).unwrap().iter().any(|t|t.kind=="chat_read"));
        assert!(crate::tasks::enqueue(&paths,&ids[0],&legacy).is_err());
    }
    #[tokio::test]
    async fn multiple_unread_messages_use_one_conversation_request() {
        let (_dir,paths,mut store,ids)=fixture();let mut reply=incoming(42,"first");
        reply["messages"].as_array_mut().unwrap().push(incoming(43,"second")["messages"][0].clone());
        persist(&mut store,&ids[0],&reply);let key=key(&paths);assert!(request(&paths,&ids[0],&key).unwrap());
        assert_eq!(count(&store,"chat_read_targets"),2);
        let (mock,http)=server(vec![(204,String::new())]).await;
        assert_eq!(super::super::sync::read_with(&crate::OfflineRunner::new(None).unwrap(),&paths,&ids[0],&key,&mock).await.unwrap(),1);
        assert_eq!(http.await.unwrap().len(),1);assert_eq!(count(&store,"chat_read_receipts"),2);
    }
    #[tokio::test]
    async fn new_inbox_progress_is_marked_even_when_detail_cache_has_only_old_messages() {
        let (_dir,paths,mut store,ids)=fixture();persist(&mut store,&ids[0],&incoming(42,"first"));let key=key(&paths);
        request(&paths,&ids[0],&key).unwrap();let runner=crate::OfflineRunner::new(None).unwrap();
        let (mock,http)=server(vec![(204,String::new())]).await;super::super::sync::read_with(&runner,&paths,&ids[0],&key,&mock).await.unwrap();http.await.unwrap();
        let mut summary=incoming(43,"inbox-new");summary["last_message"]=summary["messages"][0].clone();summary.as_object_mut().unwrap().remove("messages");
        let batch=super::super::vinted::VintedChat.parse_inbox(&store.load(&ids[0]).unwrap(),&serde_json::json!({"conversations":[summary],"pagination":{"has_next":false}})).unwrap();
        store.business_transaction(|db|super::super::repository::persist_conversations(db,&ids[0],&batch.rows,false)).unwrap();
        assert_eq!(super::super::thread(&paths,&key).unwrap().messages.len(),1);
        assert!(request(&paths,&ids[0],&key).unwrap());let (mock,http)=server(vec![(204,String::new())]).await;
        super::super::sync::read_with(&runner,&paths,&ids[0],&key,&mock).await.unwrap();assert_eq!(http.await.unwrap().len(),1);
        assert_eq!(count(&store,"chat_read_receipts"),2);
    }

    #[tokio::test]
    async fn stale_detail_cannot_erase_newer_inbox_read_progress_even_in_the_same_second() {
        for later in [false,true] {
            let (_dir,paths,mut store,ids)=fixture();let first=incoming(42,"first");persist(&mut store,&ids[0],&first);let key=key(&paths);
            request(&paths,&ids[0],&key).unwrap();let runner=crate::OfflineRunner::new(None).unwrap();
            let (mock,http)=server(vec![(204,String::new())]).await;super::super::sync::read_with(&runner,&paths,&ids[0],&key,&mock).await.unwrap();http.await.unwrap();
            let mut summary=incoming(43,"new-inbox");
            if later {summary["messages"][0]["created_at"]=serde_json::json!("2026-10-13T10:02:00Z");}
            summary["last_message"]=summary["messages"][0].clone();summary.as_object_mut().unwrap().remove("messages");
            let batch=super::super::vinted::VintedChat.parse_inbox(&store.load(&ids[0]).unwrap(),&serde_json::json!({"conversations":[summary],"pagination":{"has_next":false}})).unwrap();
            store.business_transaction(|db|super::super::repository::persist_conversations(db,&ids[0],&batch.rows,false)).unwrap();
            persist(&mut store,&ids[0],&first);
            assert!(super::super::conversations(&paths).unwrap()[0].unread);
            assert!(request(&paths,&ids[0],&key).unwrap());assert_eq!(count(&store,"chat_read_targets"),1);
        }
    }

}
