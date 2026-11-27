use crate::{DeviceReservation, environment};
use rv_core::{
    ConnectionId, StorePaths,
    registration::{Email, Environment},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

type ShutdownEntry = (std::sync::Weak<AtomicBool>, std::sync::Weak<AtomicBool>);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
fn shutdown_entries() -> &'static Mutex<Vec<ShutdownEntry>> {
    static ENTRIES: std::sync::OnceLock<Mutex<Vec<ShutdownEntry>>> = std::sync::OnceLock::new();
    ENTRIES.get_or_init(Default::default)
}
/// Synchronous quit barrier; all workers must persist results and reap children first.
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
    let entries = shutdown_entries()
        .lock()
        .map(|mut entries| std::mem::take(&mut *entries))
        .unwrap_or_default();
    for (stop, _) in &entries {
        if let Some(stop) = stop.upgrade() {
            stop.store(true, Ordering::Release);
        }
    }
    while entries
        .iter()
        .any(|(_, done)| done.upgrade().is_some_and(|d| !d.load(Ordering::Acquire)))
    {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Clone)]
pub struct Job {
    pub run_id: String,
    pub email: Email,
    pub resume: bool,
}
pub struct Request {
    pub device_id: ConnectionId,
    pub host: String,
    pub port: u16,
    pub password: String,
    pub email: Email,
    pub run_id: String,
    pub resume: bool,
    pub following: Vec<Job>,
    pub batch_emails: Vec<String>,
}
pub struct Execution {
    pub stop: Arc<AtomicBool>,
    pub events: mpsc::Receiver<Value>,
}
pub fn spawn(
    paths: StorePaths,
    env: Environment,
    request: Request,
    reservation: DeviceReservation,
) -> Execution {
    let (stop, done) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        stop.store(true, Ordering::Release);
    }
    if let Ok(mut entries) = shutdown_entries().lock() {
        entries.retain(|(_, d)| d.strong_count() > 0);
        entries.push((Arc::downgrade(&stop), Arc::downgrade(&done)));
    }
    let (tx, events) = mpsc::channel();
    let cancel = stop.clone();
    std::thread::spawn(move || {
        let _reservation = reservation;
        let active = Mutex::new(request.run_id.clone());
        let result = execute(&paths, &env, request, cancel, &active, &tx);
        let id = active.lock().map(|id| id.clone()).unwrap_or_default();
        if let Err(error) = result {
            // A host/transport failure is never registration success. Preserve all
            // checkpoint intents, even if the child disappeared before its result.
            let prior = paths
                .registration_runs()
                .ok()
                .and_then(|runs| runs.into_iter().find(|r| r.id == id));
            let value = if let Some(run) = prior.filter(|r| {
                matches!(
                    r.projection["status"].as_str(),
                    Some("completed" | "discarded")
                )
            }) {
                let mut value = run.projection;
                value["cleanup_warning"] = json!(error);
                value
            } else {
                json!({"status":"blocked","phase":"host","host_error":error,"error":{"code":"host_interrupted","outcome_unknown":true}})
            };
            let _ = paths.record_registration_event(&id, &value);
            let _ = tx.send(json!({"type":"result","run_id":id,"value":value}));
        }
        done.store(true, Ordering::Release);
        let _ = tx.send(json!({"type":"exited"}));
    });
    Execution { stop, events }
}

fn execute(
    paths: &StorePaths,
    env: &Environment,
    request: Request,
    stop: Arc<AtomicBool>,
    active: &Mutex<String>,
    events: &mpsc::Sender<Value>,
) -> Result<(), String> {
    if SHUTTING_DOWN.load(Ordering::Acquire) || stop.load(Ordering::Acquire) {
        return Err("已取消".into());
    }
    let lock_dir = paths.root.join("runtime/locks");
    std::fs::create_dir_all(&lock_dir).map_err(|_| "无法创建注册锁目录")?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_dir.join(format!("{}.lock", request.device_id)))
        .map_err(|_| "无法打开设备锁")?;
    lock.try_lock()
        .map_err(|_| "另一 RV 进程正在使用此手机注册")?;
    let _runtime_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.root.join("runtime/environment.lock"))
        .map_err(|_| "无法打开运行环境锁")?;
    _runtime_lock
        .try_lock_shared()
        .map_err(|_| "另一个 RV 正在准备 Python 环境，请稍后重试")?;
    let ready = paths
        .registration_environment()
        .map_err(|_| "无法读取运行环境配置")?;
    if ready.runtime_id.is_empty() || ready.runtime_id != env.runtime_id {
        return Err("运行环境尚未准备或已更新，请刷新并重新校验环境".into());
    }
    let mut original_env = env.clone();
    if request.resume {
        let run = paths
            .registration_runs()
            .map_err(|_| "无法读取原记录")?
            .into_iter()
            .find(|r| r.id == request.run_id)
            .ok_or("原记录不存在")?;
        if run.device_id != request.device_id.to_string()
            || run.email_id != request.email.id
            || !run.has_checkpoint
            || run.proxy_id.is_empty()
        {
            return Err("原检查点、手机或出口代理不匹配".into());
        }
        original_env.proxy_id = run.proxy_id;
    }
    let env = &original_env;
    if !request.resume {
        if !matches!(request.email.imported_status.as_str(), "待注册" | "未使用") {
            return Err("此邮箱在导入清单中已使用".into());
        }
        paths
            .validate_registration_start(request.device_id, &request.email.id)
            .map_err(|e| e.to_string())?;
    }
    environment::inspect(paths, env)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|_| "无法创建代理运行环境")?;
    let manager = rv_business::proxy::ProxyManager::new(paths.clone());
    // Hold the common exclusive gate while Python owns phone egress rotation.
    // Reuse never changes the exit; Python retains all its existing IP policy.
    let _lease=runtime.block_on(async {
        let acquire=manager.acquire(&env.proxy_id,&request.run_id,rv_business::proxy::IpPolicy::Reuse);
        tokio::pin!(acquire);
        loop {tokio::select! {
            result=&mut acquire=>break result.map_err(|e|e.to_string()),
            _=tokio::time::sleep(Duration::from_millis(100))=>if stop.load(Ordering::Acquire){break Err("已取消等待代理".into());}
        }}
    })?;
    let proxy = rv_core::workspace::WorkspaceStore::open(paths)
        .map_err(|_| "无法读取代理")?
        .proxies()
        .map_err(|_| "无法读取代理")?
        .into_iter()
        .find(|p| p.id == env.proxy_id)
        .ok_or("请先在环境设置选择代理")?;
    if !matches!(proxy.ip.rotation, rv_core::workspace::ProxyRotation::Http) {
        return Err("手机注册需要 HTTP 换 IP 链接，不支持密码 Session 轮换".into());
    }
    let change_url = proxy
        .ip
        .change_url
        .filter(|s| !s.is_empty())
        .ok_or("所选代理未配置换 IP 链接")?;
    if request.resume {
        let checkpoint = paths
            .registration_checkpoint(&request.run_id)
            .map_err(|_| "无法读取原检查点")?;
        if checkpoint["inputs"]["change_url"].as_str() != Some(change_url.as_str()) {
            return Err("原注册使用的换 IP 链接已变更，请恢复原代理配置后再续接".into());
        }
    }
    if stop.load(Ordering::Acquire) {
        return Err("已取消".into());
    }
    if request.resume {
        let run = paths
            .registration_runs()
            .map_err(|_| "无法读取原记录")?
            .into_iter()
            .find(|r| r.id == request.run_id)
            .ok_or("原记录不存在")?;
        if run.device_id != request.device_id.to_string()
            || run.email_id != request.email.id
            || !run.has_checkpoint
        {
            return Err("原检查点与所选手机或邮箱不匹配".into());
        }
    } else {
        if request.email.imported_status != "待注册" && request.email.imported_status != "未使用"
        {
            return Err("导入清单标记此邮箱已使用，不能重新注册".into());
        }
        paths
            .validate_registration_start(request.device_id, &request.email.id)
            .map_err(|e| e.to_string())?;
    }
    let mut jobs = vec![Job {
        run_id: request.run_id.clone(),
        email: request.email.clone(),
        resume: request.resume,
    }];
    jobs.extend(request.following.iter().cloned());
    let runs = paths.registration_runs().map_err(|_| "无法读取注册记录")?;
    let mut seen = std::collections::HashSet::new();
    for job in &jobs {
        if !seen.insert(job.email.id.clone()) {
            return Err("批量清单包含重复邮箱".into());
        }
        if !job.resume
            && (runs.iter().any(|r| r.email_id == job.email.id)
                || !matches!(job.email.imported_status.as_str(), "待注册" | "未使用"))
        {
            return Err("批量清单包含已使用的邮箱".into());
        }
    }
    let mut child = Command::new(environment::python(paths))
        .args(["-u", "-m", "vinted.rv_bridge"])
        .current_dir(environment::runtime_project(paths))
        .env("PYTHONPYCACHEPREFIX", paths.root.join("runtime/pycache"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "无法启动 Python 注册进程")?;
    let input = Arc::new(Mutex::new(
        child.stdin.take().ok_or("Python 输入管道不可用")?,
    ));
    let items=jobs.iter().map(|job|json!({"run_id":job.run_id,"resume":job.resume,
        "inputs":{"email":job.email.email,"username":job.email.username,"code_url":job.email.code_url,"change_url":change_url}})).collect::<Vec<_>>();
    let initial = json!({"command":if jobs.len()>1{"batch"}else if request.resume{"resume"}else{"start"},"run_id":request.run_id,
        "host":request.host,"port":request.port,"password":request.password,"items":items});
    let errors = child.stderr.take().ok_or("Python 错误管道不可用")?;
    let output = child.stdout.take().ok_or("Python 输出管道不可用")?;
    let child = Arc::new(Mutex::new(child));
    let finished = Arc::new(AtomicBool::new(false));
    let _reap = ChildGuard {
        child: child.clone(),
        finished: finished.clone(),
    };
    write(&input, &initial)?;
    let writer = input.clone();
    let child_finished = finished.clone();
    let watched_child = child.clone();
    let stopper = std::thread::spawn(move || {
        let mut requested = None;
        while !child_finished.load(Ordering::Acquire) {
            if stop.load(Ordering::Acquire) {
                let start = requested.get_or_insert_with(|| {
                    let _ = write(&writer, &json!({"command":"stop"}));
                    std::time::Instant::now()
                });
                if start.elapsed() > Duration::from_secs(60) {
                    // A stuck child cannot keep the device lock or quit barrier forever.
                    // Forced termination is an unknown outcome, never success.
                    if let Ok(mut child) = watched_child.lock() {
                        let _ = child.kill();
                    }
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let cleanup_failed = Arc::new(AtomicBool::new(false));
    let cleanup = cleanup_failed.clone();
    let error_reader = std::thread::spawn(move || {
        // Drain bounded chunks, discarding raw stderr, including any SDK output.
        let mut reader = BufReader::new(errors);
        loop {
            let mut line = String::new();
            let read = reader.by_ref().take(65536).read_line(&mut line);
            match read {
                Ok(0) | Err(_) => break,
                _ => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        if v["status"] == "cleanup_failed" {
                            cleanup.store(true, Ordering::Release);
                        }
                    }
                }
            }
        }
    });
    let mut reader = BufReader::new(output);
    let mut terminal = None;
    let mut cursor = 0usize;
    let mut settled = std::collections::HashSet::<String>::new();
    let protocol = (|| -> Result<(), String> {
        loop {
            let mut line = String::new();
            let n = reader
                .by_ref()
                .take(2 * 1024 * 1024 + 1)
                .read_line(&mut line)
                .map_err(|_| "Python 进度管道断开")?;
            if n == 0 {
                break;
            }
            if n > 2 * 1024 * 1024 {
                return Err("Python 消息超过限制".into());
            }
            let message: Value =
                serde_json::from_str(&line).map_err(|_| "Python 返回非协议消息")?;
            if message["type"] == "rpc" {
                let job = &jobs[cursor];
                let result = if message["run_id"].as_str() != Some(job.run_id.as_str())
                    || settled.contains(&job.run_id)
                {
                    Err("过期或不匹配的注册消息".into())
                } else {
                    if let Ok(mut current) = active.lock() {
                        *current = job.run_id.clone();
                    }
                    handle_rpc(
                        paths,
                        env,
                        &request,
                        job,
                        &message,
                        events,
                        cursor,
                        jobs.len(),
                    )
                };
                if result.is_ok() && message["method"] == "account_result" {
                    settled.insert(job.run_id.clone());
                    if matches!(
                        message["value"]["status"].as_str(),
                        Some("completed" | "discarded")
                    ) && cursor + 1 < jobs.len()
                    {
                        cursor += 1;
                    }
                }
                write(
                    &input,
                    &match result {
                        Ok(value) => json!({"value":value}),
                        Err(_) => json!({"error":"storage_failed"}),
                    },
                )?;
            } else if message["type"] == "result" {
                let id = message["run_id"].as_str().ok_or("最终结果缺少执行标识")?;
                if !jobs.iter().any(|job| job.run_id == id) {
                    return Err("最终结果不属于本次执行".into());
                }
                if let Ok(mut current) = active.lock() {
                    *current = id.into();
                }
                terminal = Some((id.to_owned(), sanitize(&message["value"])));
            } else {
                return Err("未知 Python 消息".into());
            }
        }
        Ok(())
    })();
    if protocol.is_err() {
        let _ = write(&input, &json!({"command":"stop"}));
        if let Ok(mut child) = child.lock() {
            let _ = child.kill();
        }
    }
    let status = loop {
        if let Some(status) = child
            .lock()
            .map_err(|_| "Python 进程锁不可用")?
            .try_wait()
            .map_err(|_| "无法确认 Python 进程退出")?
        {
            break status;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    finished.store(true, Ordering::Release);
    let _ = stopper.join();
    let _ = error_reader.join();
    protocol?;
    if !status.success() {
        return Err("Python 进程异常退出，保留原检查点".into());
    }
    let (terminal_id, mut terminal) = terminal.ok_or("Python 进程未返回最终结果，保留原检查点")?;
    if cleanup_failed.load(Ordering::Acquire) {
        terminal["cleanup_warning"] = json!("锁屏或断开连接失败");
    }
    let prior = paths
        .registration_runs()
        .map_err(|_| "无法读取已保存结果")?
        .into_iter()
        .find(|r| r.id == terminal_id)
        .map(|r| r.projection);
    terminal = reconcile_terminal(prior, terminal);
    paths
        .record_registration_result(&terminal_id, &terminal)
        .map_err(|_| "无法保存最终结果，保留原检查点")?;
    let _ = events.send(json!({"type":"result","run_id":terminal_id,"value":terminal}));
    Ok(())
}

fn reconcile_terminal(prior: Option<Value>, reported: Value) -> Value {
    if let Some(mut prior) =
        prior.filter(|value| matches!(value["status"].as_str(), Some("completed" | "discarded")))
    {
        if reported["status"] != prior["status"] {
            prior["cleanup_warning"] = json!("账号结果已保存，后续进程发生异常；请查看执行记录");
            return prior;
        }
    }
    reported
}

struct ChildGuard {
    child: Arc<Mutex<std::process::Child>>,
    finished: Arc<AtomicBool>,
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        self.finished.store(true, Ordering::Release);
    }
}

fn write(input: &Arc<Mutex<std::process::ChildStdin>>, value: &Value) -> Result<(), String> {
    let mut input = input.lock().map_err(|_| "Python 管道锁不可用")?;
    serde_json::to_writer(&mut *input, value).map_err(|_| "无法发送 Python 指令")?;
    input
        .write_all(b"\n")
        .and_then(|_| input.flush())
        .map_err(|_| "Python 指令管道断开".into())
}
fn handle_rpc(
    paths: &StorePaths,
    env: &Environment,
    request: &Request,
    job: &Job,
    message: &Value,
    events: &mpsc::Sender<Value>,
    index: usize,
    total: usize,
) -> Result<Value, String> {
    let id = &job.run_id;
    match message["method"].as_str().unwrap_or("") {
        "checkpoint_load" => paths.registration_checkpoint(id).map_err(|e| e.to_string()),
        "checkpoint_save" => {
            let mut checkpoint = message["value"].clone();
            if !request.batch_emails.is_empty() {
                checkpoint["rv_batch"] = json!({"emails":request.batch_emails,"device_id":request.device_id.to_string(),"proxy_id":env.proxy_id});
            }
            if job.resume {
                paths.save_registration_checkpoint(id, &checkpoint)
            } else {
                paths.begin_registration_checkpoint(
                    id,
                    request.device_id,
                    &job.email.id,
                    &env.proxy_id,
                    &checkpoint,
                )
            }
            .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "ip_claim" => {
            let ip = message["ip"]
                .as_str()
                .ok_or("IP 无效")?
                .parse()
                .map_err(|_| "IP 无效")?;
            paths
                .claim_registration_ip(ip, &env.proxy_id, id)
                .map(Value::Bool)
                .map_err(|e| e.to_string())
        }
        "progress" => {
            let value = sanitize(&message["value"]);
            paths
                .record_registration_event(id, &value)
                .map_err(|e| e.to_string())?;
            let _ = events.send(json!({"type":"progress","run_id":id,"email_id":job.email.id,"index":index+1,"total":total,"value":value}));
            Ok(Value::Null)
        }
        "account_result" => {
            let value = sanitize(&message["value"]);
            if !matches!(
                value["status"].as_str(),
                Some("completed" | "discarded" | "blocked")
            ) {
                return Err("未知注册结果".into());
            }
            let checkpoint = paths
                .registration_checkpoint(id)
                .map_err(|_| "原检查点不可用")?;
            if (value["status"] == "completed"
                && (checkpoint["state"] != "done"
                    || checkpoint["data"]["completed"] != true
                    || checkpoint["data"]["backup"]["verified"] != true))
                || (value["status"] == "discarded"
                    && (checkpoint["state"] != "discarded"
                        || checkpoint["data"]["discard_result"]["verified"] != true
                        || checkpoint["data"]["discard_result"]["backup_created"] != false))
            {
                return Err("终态与检查点不一致".into());
            }
            paths
                .record_registration_result(id, &value)
                .map_err(|_| "无法保存本项结果")?;
            let _=events.send(json!({"type":"account_result","run_id":id,"email_id":job.email.id,"index":index+1,"total":total,"value":value}));
            Ok(Value::Null)
        }
        _ => Err("未知存储方法".into()),
    }
}
/// Allowlist at both sides of the private pipe. No inputs, URLs, OCR or tokens.
fn sanitize(value: &Value) -> Value {
    let mut out = json!({});
    for key in [
        "status",
        "phase",
        "resume_state",
        "timestamp",
        "submit_retries",
        "automatic_recoveries",
        "query_retries",
    ] {
        if let Some(v) = value.get(key) {
            out[key] = v.clone();
        }
    }
    if let Some(error) = value.get("error").filter(|v| v.is_object()) {
        let mut safe = json!({});
        for k in [
            "code",
            "phase",
            "exception_type",
            "outcome_unknown",
            "retryable_read",
            "http_status",
            "ocr_recoveries",
        ] {
            if let Some(v) = error.get(k) {
                safe[k] = v.clone();
            }
        }
        out["error"] = safe;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_bridge_failure_cannot_revoke_a_committed_account() {
        for status in ["completed", "discarded"] {
            let result = reconcile_terminal(
                Some(json!({"status":status})),
                json!({"status":"blocked","phase":"bridge"}),
            );
            assert_eq!(result["status"], status);
            assert!(result["cleanup_warning"].is_string());
        }
    }
    #[cfg(unix)]
    #[test]
    fn child_guard_reaps_an_unfinished_process() {
        let child = Arc::new(Mutex::new(Command::new("sleep").arg("30").spawn().unwrap()));
        let finished = Arc::new(AtomicBool::new(false));
        drop(ChildGuard {
            child: child.clone(),
            finished: finished.clone(),
        });
        assert!(finished.load(Ordering::Acquire));
        assert!(!child.lock().unwrap().try_wait().unwrap().unwrap().success());
    }
    #[test]
    fn progress_does_not_persist_sensitive_fields() {
        let safe = sanitize(
            &json!({"status":"blocked","inputs":{"password":"secret"},"checkpoint_path":"secret","error":{"code":"timeout","message":"https://secret.test"}}),
        );
        assert!(!safe.to_string().contains("secret"));
        assert_eq!(safe["error"]["code"], "timeout");
    }
    #[test]
    fn device_reservation_is_exclusive_and_released() {
        let id = ConnectionId::new();
        let held = DeviceReservation::acquire(id).unwrap();
        assert!(DeviceReservation::acquire(id).is_err());
        drop(held);
        assert!(!crate::device_busy(id));
    }
}
