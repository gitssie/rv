//! Interactive chat operations share HTTP/storage with cron consumers, without Tasks.
use super::*;
use crate::{OfflineRunner, Operation};
use rv_core::{StorePaths,workspace::{AppId,WorkspaceStore},
};
use std::sync::{Arc,Mutex,OnceLock,Weak};
#[derive(Clone,Debug,PartialEq,Eq,Hash)]
pub enum ChatSync {Inbox,Thread(String),OpenThread(String),SendPending(String),MarkRead(String),
}
impl ChatSync {
    pub fn label(&self)->&'static str {match self {Self::Inbox=>"刷新会话",Self::Thread(_)|Self::OpenThread(_)=>"刷新消息",Self::SendPending(_)=>"发送消息",Self::MarkRead(_)=>"标记已读",
        }}
}
pub async fn synchronize(paths:StorePaths,id:AppId,operation:ChatSync)->Result<(),String> {
    crate::executor::runtime()?.spawn(async move {
        use tracing::Instrument;
        let span=tracing::info_span!("chat_sync",app_id=%id.as_str(),operation=operation.label());
        async move {
            let store=WorkspaceStore::open(&paths).map_err(|e|e.to_string())?;
            let app=store.load(&id).map_err(|e|e.to_string())?;
            let plugin=strategy(&app.bundle_id).ok_or("此 App 尚未接入聊天")?;
            let runner=OfflineRunner::new(None)?;
                let runner = if matches!(&operation, ChatSync::OpenThread(_)) {
                    runner
                } else {
                    runner.prepare_interactive(&paths, &id).await?
                };
                match operation {
                ChatSync::Inbox=>{
                    runner.chat_interactive(&paths,&id,Action::Inbox).await?;
                    runner.run(&paths,&id,Operation::NotificationStats).await.map_err(|e|format!("会话已更新，但未读数量刷新失败：{e}"))
                }
                    ChatSync::Thread(key)=> {
                        refresh_thread_with(&runner,&paths,&id,&key,true,plugin.as_ref()).await
                    }
                    ChatSync::OpenThread(key)=> {
                        refresh_thread_with(&runner,&paths,&id,&key,false,plugin.as_ref()).await
                    }
                    ChatSync::SendPending(key)=> {
                        dispatch_with(&runner,&paths,&id,&key,plugin.as_ref()).await
                    }
                    ChatSync::MarkRead(key)=>{
                    request_read(&paths,&id,&key)?;
                    let processed=read_with(&runner,&paths,&id,&key,plugin.as_ref()).await?;
                    if processed>0 {runner.run(&paths,&id,Operation::NotificationStats).await.map_err(|e|format!("已标记已读，但未读数量刷新失败：{e}"))?;}
                    Ok(())
                }
                }
        }.instrument(span).await
    }).await.map_err(|e|format!("聊天操作中断：{e}"))?
}
pub(super) async fn read_with(runner:&OfflineRunner,paths:&StorePaths,id:&AppId,key:&str,plugin:&dyn ChatStrategy,
)->Result<usize,String> {
    let gate=conversation_gate(paths,key)?;let _guard=gate.lock().await;
    let mut total=0;
    loop {
        let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
        let pending:bool=store.business_read(|db|db.query_row("SELECT EXISTS(SELECT 1 FROM chat_read_targets t WHERE t.conversation_id=c.id) FROM chat_conversations c WHERE c.id=?1 AND c.app_id=?2",rusqlite::params![key,id.as_str()],|r|r.get(0)).map_err(Into::into)).map_err(|e|e.to_string())?;
        if !pending {return Ok(total);}
        let count=runner.chat_workflow_execute(paths,id,None,workflow::Workflow::Read,plugin,Some(key)).await?;
        if count==0 {return Ok(total);}
        total+=count;
    }
}
const THREAD_CACHE_SECONDS:i64=30*60;
fn fresh_thread(fetched_at:Option<i64>,now:i64)->bool {
    fetched_at.is_some_and(|at|at>0 && now>=at && now-at<THREAD_CACHE_SECONDS)
}
pub(super) async fn refresh_thread_with(runner:&OfflineRunner,paths:&StorePaths,id:&AppId,key:&str,force:bool,plugin:&dyn ChatStrategy,
)->Result<(),String> {
    refresh_thread_scoped(runner,paths,id,key,force,plugin,true).await
}
pub(crate) async fn refresh_thread_tool(paths:&StorePaths,id:&AppId,key:&str,
)->Result<(),String> {
    let runner=OfflineRunner::new(None)?;
    let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    let app=store.load(id).map_err(|e|e.to_string())?;
    let plugin=strategy(&app.bundle_id).ok_or("此 App 尚未接入聊天")?;
    refresh_thread_scoped(&runner,paths,id,key,true,plugin.as_ref(),false).await
}
async fn refresh_thread_scoped(runner:&OfflineRunner,paths:&StorePaths,id:&AppId,key:&str,force:bool,plugin:&dyn ChatStrategy,remember_selection:bool,
)->Result<(),String> {
    // Check freshness after waiting: another window may have just refreshed it.
    let gate=conversation_gate(paths,key)?;let _guard=gate.lock().await;
    let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    let (remote,fetched_at)=store.business_read(|db| {
        db.query_row("SELECT c.remote_id,s.fetched_at FROM chat_conversations c LEFT JOIN chat_detail_sync s ON s.conversation_id=c.id WHERE c.app_id=?1 AND c.id=?2",rusqlite::params![id.as_str(),key],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<i64>>(1)?))).map_err(Into::into)
    }).map_err(|e|format!("读取当前店铺会话失败：{e}"))?;
    if remember_selection {remember(paths,id,key)?;}
    // Old uncertain offers resume even when the ordinary thread cache is fresh.
    let _=super::offers::start_auto_recovery(paths,id,key);
    if !force && fresh_thread(fetched_at,super::service::now()) {return Ok(());}
    runner.chat_interactive_with(paths,id,Action::Thread(remote),plugin).await
}
fn conversation_remote(paths:&StorePaths,id:&AppId,key:&str)->Result<String,String> {
    WorkspaceStore::open(paths).and_then(|mut s| {
            s.business_transaction(|db| {
        repository::schema(db)?;
        db.query_row("SELECT remote_id FROM chat_conversations WHERE app_id=?1 AND id=?2",rusqlite::params![id.as_str(),key],|r|r.get(0),
                ).map_err(Into::into)
    })
        }).map_err(|error|format!("读取当前店铺会话失败：{error}"))
}
fn remember(paths:&StorePaths,id:&AppId,key:&str)->Result<(),String> {
    WorkspaceStore::open(paths).and_then(|mut s|s.business_transaction(|db| {
        db.execute("INSERT INTO chat_view_state(app_id,conversation_id) VALUES(?1,?2) ON CONFLICT(app_id) DO UPDATE SET conversation_id=excluded.conversation_id WHERE chat_view_state.conversation_id IS NOT excluded.conversation_id",rusqlite::params![id.as_str(),key])?;Ok(())
    })).map_err(|e|e.to_string())
}
// Serialize interactive sends and thread refreshes, including multiple windows.
fn conversation_gate(paths:&StorePaths,key:&str)->Result<Arc<tokio::sync::Mutex<()>>,String> {
    type Gates=std::collections::HashMap<(std::path::PathBuf,String),Weak<tokio::sync::Mutex<()>>>;
    static GATES:OnceLock<Mutex<Gates>>=OnceLock::new();
    let database=std::fs::canonicalize(&paths.database).map_err(|e|e.to_string())?;
    let mut gates=GATES.get_or_init(Default::default).lock().unwrap();gates.retain(|_,v|v.strong_count()>0);
    let key=(database,key.to_string());
    if let Some(gate)=gates.get(&key).and_then(Weak::upgrade){return Ok(gate);
    }
    let gate=Arc::new(tokio::sync::Mutex::new(()));gates.insert(key,Arc::downgrade(&gate));Ok(gate)
}
pub(super) async fn dispatch_with(runner:&OfflineRunner,paths:&StorePaths,id:&AppId,key:&str,plugin:&dyn ChatStrategy,
)->Result<(),String> {
    let gate=conversation_gate(paths,key)?;let _send=gate.lock().await;
    let remote=conversation_remote(paths,id,key)?;
    loop {
        let processed=runner.chat_workflow_execute(paths,id,None,workflow::Workflow::Send,plugin,Some(key)).await?;
        if processed==0{return Ok(());
        }
        // Reconcile the returned platform message ID before consuming the next send.
        runner.chat_interactive_with(paths,id,Action::Thread(remote.clone()),plugin).await
            .map_err(|e|format!("消息已提交，但刷新会话失败：{e}"))?;
    }
}

#[cfg(test)]
mod freshness_tests {
    use super::super::tests::{REMOTE,detail, fixture, server};
    use super::*;
    fn seed(paths:&StorePaths,store:&mut WorkspaceStore,id:&AppId,fetched_at:Option<i64>,
    )->String {
        let batch=super::super::vinted::VintedChat.parse_detail(&store.load(id).unwrap(),REMOTE,&detail()).unwrap();
        store.business_transaction(|db|super::super::repository::persist_detail(db,id,&batch)).unwrap();
        let key=conversations(paths).unwrap().remove(0).id;
        store.business_transaction(|db| {
            if let Some(at)=fetched_at {db.execute("UPDATE chat_detail_sync SET fetched_at=?2 WHERE conversation_id=?1",rusqlite::params![key,at],
                    )?;}
            else {db.execute("DELETE FROM chat_detail_sync WHERE conversation_id=?1",[&key],
                    )?;}
            Ok(())
        }).unwrap();key
    }
    #[test]
    fn cache_window_is_thirty_minutes_and_future_clock_is_not_fresh() {
        let now=10000;
        assert!(fresh_thread(Some(now),now));assert!(fresh_thread(Some(now-1799),now));
        assert!(!fresh_thread(Some(now-1800),now));assert!(!fresh_thread(Some(now+1),now));
        assert!(!fresh_thread(None,now));assert!(!fresh_thread(Some(0),now));
    }
    #[tokio::test]
    async fn entering_recent_conversation_only_uses_cached_data() {
        let (_dir,paths,mut store,ids)=fixture();let key=seed(&paths,&mut store,&ids[0],Some(super::super::service::now()-60),
        );
        let (mock,http)=server(vec![]).await;
        refresh_thread_with(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&key,false,&mock,
        ).await.unwrap();
        assert_eq!(http.await.unwrap().len(),0);assert_eq!(thread(&paths,&key).unwrap().messages.len(),1);
    }
    #[tokio::test]
    async fn tool_refresh_does_not_change_gui_selection_or_create_read_intent() {
        let (_dir,paths,mut store,ids)=fixture();let key=seed(&paths,&mut store,&ids[0],None);
        store.business_transaction(|db| {db.execute("DELETE FROM chat_view_state",[])?;Ok(())}).unwrap();
        let (mock,http)=server(vec![(200,detail().to_string())]).await;
        refresh_thread_scoped(&OfflineRunner::new(None).unwrap(),&paths,&ids[0],&key,true,&mock,false,
        ).await.unwrap();
        assert_eq!(http.await.unwrap().len(),1);
        let (selected,read):(i64,i64)=store.business_read(|db|db.query_row("SELECT (SELECT count(*) FROM chat_view_state),(SELECT count(*) FROM chat_read_requests)",[],|r|Ok((r.get(0)?,r.get(1)?))).map_err(Into::into)).unwrap();
        assert_eq!((selected,read),(0,0));
    }
    #[tokio::test]
    async fn expired_cache_and_explicit_refresh_fetch_but_subsequent_entry_does_not() {
        for force in [false,true] {
            let (_dir,paths,mut store,ids)=fixture();
            let key=seed(&paths,&mut store,&ids[0],Some(super::super::service::now()-if force {60}else{1800}),
            );
            let (mock,http)=server(vec![(200,detail().to_string())]).await;
            let runner=OfflineRunner::new(None).unwrap();
            refresh_thread_with(&runner,&paths,&ids[0],&key,force,&mock).await.unwrap();
            assert_eq!(http.await.unwrap().len(),1);
            refresh_thread_with(&runner,&paths,&ids[0],&key,false,&mock).await.unwrap();
        }
    }
    #[tokio::test]
    async fn simultaneous_entries_share_one_successful_refresh() {
        let (_dir,paths,mut store,ids)=fixture();let key=seed(&paths,&mut store,&ids[0],None);
        let (mock,http)=server(vec![(200,detail().to_string())]).await;
        let runner=OfflineRunner::new(None).unwrap();
        let (a,b)=tokio::join!(refresh_thread_with(&runner,&paths,&ids[0],&key,false,&mock),refresh_thread_with(&runner,&paths,&ids[0],&key,false,&mock));
        a.unwrap();b.unwrap();assert_eq!(http.await.unwrap().len(),1);
    }
    #[tokio::test]
    async fn failed_refresh_does_not_extend_cache_and_other_accounts_cannot_reuse_it() {
        let (_dir,paths,mut store,ids)=fixture();let stale=super::super::service::now()-3600;
        let key=seed(&paths,&mut store,&ids[0],Some(stale));
        let (mock,http)=server(vec![(500,"{}".into())]).await;
        let runner=OfflineRunner::new(None).unwrap();
        assert!(refresh_thread_with(&runner,&paths,&ids[0],&key,false,&mock).await.is_err());
        assert_eq!(http.await.unwrap().len(),1);
        let saved:i64=store.business_read(|db| {
                db.query_row("SELECT fetched_at FROM chat_detail_sync WHERE conversation_id=?1",[&key],|r|r.get(0),
                ).map_err(Into::into)
            }).unwrap();
        assert_eq!(saved,stale);
        assert!(refresh_thread_with(&runner,&paths,&ids[1],&key,false,&mock).await.is_err());
    }
}
