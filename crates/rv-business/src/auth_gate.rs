//! Await the existing credential updater before sending an expired access token.
use crate::*;
use std::{collections::HashMap,sync::{Arc,Mutex,OnceLock},time::{Duration,Instant},path::PathBuf};
struct Gate {lock:tokio::sync::Mutex<()>,refresh:Arc<tokio::sync::Mutex<()>>,failure:Mutex<Option<(String,Instant,String,bool)>>}
struct UpdateFailure {message:String,retryable:bool}
impl From<String> for UpdateFailure {fn from(message:String)->Self {Self {message,retryable:true}}}
impl From<&str> for UpdateFailure {fn from(message:&str)->Self {message.to_owned().into()}}
fn gate(paths:&StorePaths,id:&AppId)->Result<Arc<Gate>,String> {
    type Gates=HashMap<(PathBuf,String),Arc<Gate>>;
    static GATES:OnceLock<Mutex<Gates>>=OnceLock::new();
    let key=(std::fs::canonicalize(&paths.database).map_err(|e|e.to_string())?,id.as_str().to_owned());
    Ok(GATES.get_or_init(Default::default).lock().unwrap().entry(key).or_insert_with(||Arc::new(Gate {lock:tokio::sync::Mutex::new(()),refresh:Arc::new(tokio::sync::Mutex::new(())),failure:Mutex::new(None)})).clone())
}
pub(crate) async fn refresh_lock(paths:&StorePaths,id:&AppId)->Result<tokio::sync::OwnedMutexGuard<()>,String> {
    Ok(gate(paths,id)?.refresh.clone().lock_owned().await)
}
// A boxed Send boundary breaks the refresh -> transport -> admission future cycle.
fn refresh_direct<'a>(paths:&'a StorePaths,id:&'a AppId)->std::pin::Pin<Box<dyn std::future::Future<Output=Result<(),String>>+Send+'a>> {
    Box::pin(async move {OfflineRunner::new(None)?.run(paths,id,Operation::Refresh).await})
}
fn usable(auth:&AppAuth)->bool {!auth.access_token_rejected() && !auth.access_token_expired_at(chrono::Utc::now().timestamp())}
fn current(paths:&StorePaths,id:&AppId)->Result<AppAuth,String> {
    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    if store.load(id).map_err(|e|e.to_string())?.archived {return Err("账号已归档".into());}
    store.request_auth(id).map_err(|e|e.to_string())?.ok_or_else(||"缺少账号凭据".into())
}
fn require_rv_source(paths:&StorePaths,id:&AppId)->Result<(),String> {
    let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    if !matches!(store.token_source(id).map_err(|e|e.to_string())?,TokenSource::Rv) {
        return Err("Token 由手机提供，访问令牌已过期或失效，请从来源更新；RV 不自动刷新".into());
    }
    Ok(())
}
pub(crate) fn kick(paths:&StorePaths,id:&AppId)->Result<(),String> {
    require_rv_source(paths,id)?;
    let (paths,id)=(paths.clone(),id.clone());
    crate::executor::runtime()?.spawn(async move {
        if let Err(error)=ready(&paths,&id).await {tracing::warn!(app_id=%id.as_str(),%error,"Access token update did not become ready");}
    });
    Ok(())
}
pub(crate) async fn ready(paths:&StorePaths,id:&AppId)->Result<AppAuth,String> {
    let auth=current(paths,id)?;if usable(&auth) {return Ok(auth);}
    require_rv_source(paths,id)?;
    let gate=gate(paths,id)?;let _guard=gate.lock.lock().await;
    let auth=current(paths,id)?;if usable(&auth) {return Ok(auth);}
    use sha2::{Digest,Sha256};
    let mut digest=Sha256::new();digest.update(auth.access_token.as_bytes());digest.update([0]);digest.update(auth.refresh_token.as_deref().unwrap_or("").as_bytes());
    let fingerprint=format!("{:x}",digest.finalize());
    if let Some((old,at,error,retryable))=&*gate.failure.lock().unwrap() {
        if old==&fingerprint && (!retryable || at.elapsed()<Duration::from_secs(30)) {return Err(error.clone());}
    }
    let result=wait_for_update(paths,id).await;
    if let Err(error)=&result {*gate.failure.lock().unwrap()=Some((fingerprint,Instant::now(),error.message.clone(),error.retryable));}
    result.map_err(|error|error.message)
}
async fn wait_for_update(paths:&StorePaths,id:&AppId)->Result<AppAuth,UpdateFailure> {
    let deadline=tokio::time::Instant::now()+Duration::from_secs(45);
    use rv_core::events::{workspace_bus,WorkspaceChanged};
    let events=workspace_bus(paths).map_err(|e|e.to_string())?.subscribe::<WorkspaceChanged>();
    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
    require_rv_source(paths,id)?;
    let scheduled=store.configured_tasks(id).map_err(|e|e.to_string())?.iter().any(|task|task.kind=="refresh" && task.task_key.as_deref()==Some("keepalive") && task.enabled);
    let running=store.business_read(|db|db.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE app_id=?1 AND kind='refresh' AND status='running')",[id.as_str()],|r|r.get::<_,bool>(0)).map_err(Into::into)).map_err(|e|e.to_string())?;
    if scheduled || running {
        if scheduled {store.request_access_token(id).map_err(|e|e.to_string())?;}
        drop(store);
    } else {
        drop(store);
        // An uncertain refresh may have consumed its refresh token. Do not
        // let automatic offer reads replay that refresh on the next attempt.
        match tokio::time::timeout_at(deadline,refresh_direct(paths,id)).await {
            Ok(Ok(()))=>{},
            Ok(Err(message))=>return Err(UpdateFailure {retryable:message.starts_with(CONNECT_FAILURE),message}),
            Err(_)=>return Err(UpdateFailure {retryable:false,message:"更新访问令牌超时，刷新结果待确认；未发送业务请求".into()}),
        }
    }
    loop {
        require_rv_source(paths,id)?;
        let auth=current(paths,id)?;if usable(&auth) {return Ok(auth);}
        tokio::select! {
            event=events.recv()=>{event.map_err(|_|"凭据更新通知已关闭")?;}
            _=tokio::time::sleep(Duration::from_secs(1))=>{} // Other RV processes share SQLite, not EventBus.
            _=tokio::time::sleep_until(deadline)=>return Err("等待有效访问令牌超时，未发送业务请求".into()),
        }
    }
}
