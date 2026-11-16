//! Bounded automatic read-only recovery, resumed on conversation entry.
use super::*;
use std::{collections::HashMap, path::PathBuf, sync::{Mutex,OnceLock}, time::Instant};

type Key=(PathBuf,String,String,String);
struct Slot {active:bool,retry_after:Instant}
fn jobs()->&'static Mutex<HashMap<Key,Slot>> {
    static JOBS:OnceLock<Mutex<HashMap<Key,Slot>>>=OnceLock::new();
    JOBS.get_or_init(Default::default)
}
fn key(paths:&StorePaths,id:&AppId,conversation:&str,remote:&str)->Key {
    (std::fs::canonicalize(&paths.database).unwrap_or_else(|_|paths.database.clone()),id.as_str().into(),conversation.into(),remote.into())
}
struct Job {key:Key,paths:StorePaths}
impl Drop for Job {
    fn drop(&mut self) {
        if let Some(slot)=jobs().lock().unwrap().get_mut(&self.key) {
            slot.active=false;slot.retry_after=Instant::now()+Duration::from_secs(120);
        }
        notify(&self.paths,&self.key.1,&self.key.2);
    }
}
fn notify(paths:&StorePaths,id:&str,conversation:&str) {
    use rv_core::events::{workspace_bus,WorkspaceChanged,EntityChange,ChangeDomain};
    if let Ok(bus)=workspace_bus(paths) {bus.post(WorkspaceChanged {changes:vec![EntityChange {
        domain:ChangeDomain::Messages,app_id:Some(id.into()),conversation_id:Some(conversation.into()),task_id:None,
    }]});}
}
pub(in crate::chat) fn recovery_active(paths:&StorePaths,id:&AppId,conversation:&str,remote:&str)->bool {
    jobs().lock().unwrap().get(&key(paths,id,conversation,remote)).is_some_and(|slot|slot.active)
}
fn pending(paths:&StorePaths,id:&AppId,conversation:&str)->Result<Vec<(String,String)>,String> {
    WorkspaceStore::open(paths).and_then(|store|store.business_read(|db| {
        writable_in(db,id)?;
        let mut query=db.prepare("SELECT m.id,m.remote_id FROM chat_offer_actions a JOIN chat_conversations c ON c.id=a.conversation_id JOIN chat_messages m ON m.conversation_id=c.id AND m.remote_id=a.remote_message_id WHERE c.id=?1 AND c.app_id=?2 AND a.status IN ('running','unknown','submitted') AND a.action IN ('接受出价','驳回出价') AND json_extract(m.data,'$.kind')='legacy_offer_request' AND json_extract(m.data,'$.payload.data.entity.status')=10 AND json_extract(m.data,'$.payload.data.entity.current')=1")?;
        query.query_map(params![conversation,id.as_str()],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<Result<Vec<_>,_>>().map_err(Into::into)
    })).map_err(|e|e.to_string())
}
pub(in crate::chat) fn start_auto_recovery(paths:&StorePaths,id:&AppId,conversation:&str)->Result<bool,String> {
    let pending=pending(paths,id,conversation)?;
    if pending.is_empty() {return Ok(false);}
    let runtime=crate::executor::runtime()?;
    let mut recovering=false;
    for (message,remote) in pending {
        let key=key(paths,id,conversation,&remote);
        {
            let mut jobs=jobs().lock().unwrap();let now=Instant::now();
            jobs.retain(|_,slot|slot.active || slot.retry_after>now);
            if let Some(slot)=jobs.get(&key) {recovering|=slot.active;continue;}
            jobs.insert(key.clone(),Slot {active:true,retry_after:now});
        }
        recovering=true;
        let (paths,id,conversation)=(paths.clone(),id.clone(),conversation.to_owned());
        let job=Job {key,paths:paths.clone()};
        notify(&paths,id.as_str(),&conversation);
        runtime.spawn(async move {
            let result=async {
                let app=WorkspaceStore::open(&paths).map_err(|e|e.to_string())?.load(&id).map_err(|e|e.to_string())?;
                let plugin=strategy(&app.bundle_id).ok_or("此 App 不支持出价操作")?;
                auto_recover(&OfflineRunner::new(None)?,&paths,&id,&conversation,&message,plugin.as_ref(),&[0,2,10,95]).await
            }.await;
            if let Err(error)=result {tracing::warn!(app_id=%id.as_str(),%error,"Offer result remains uncertain after automatic reads");}
            drop(job);
        });
    }
    Ok(recovering)
}
pub(super) async fn auto_recover(runner:&OfflineRunner,paths:&StorePaths,id:&AppId,conversation:&str,message:&str,plugin:&dyn ChatStrategy,schedule:&[u64])->Result<OfferRecovery,String> {
    let started=tokio::time::Instant::now();let mut last="平台状态尚未确认".to_string();
    for seconds in schedule {
        tokio::time::sleep_until(started+Duration::from_secs(*seconds)).await;
        if !pending(paths,id,conversation)?.iter().any(|(candidate,_)|candidate==message) {return Ok(OfferRecovery::Resolved);}
        match recover_perform(runner,paths,id,conversation,message,plugin).await {
            Ok(result)=>return Ok(result),Err(error)=>last=error,
        }
    }
    Err(last)
}
