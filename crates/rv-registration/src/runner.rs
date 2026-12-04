use crate::{DeviceReservation, environment};
use rv_core::{
    ConnectionId, StorePaths,
    registration::{Email, Environment},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::Stdio,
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
    pub resume_at: Option<String>,
    pub batch_emails: Vec<String>,
    pub import_batch_id: Option<String>,
    pub change_url: String,
    pub start_at: Option<String>,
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
            let failed = json!({"status":"blocked","phase":"host","host_error":error,"error":{"code":"host_interrupted","outcome_unknown":true}});
            let value = terminal_projection(&paths, &id, failed.clone()).unwrap_or(failed);
            let _ = paths.record_registration_result(&id, &value);
            let _ = tx.send(json!({"type":"result","run_id":id,"value":value}));
        }
        done.store(true, Ordering::Release);
        let _ = tx.send(json!({"type":"exited"}));
    });
    Execution { stop, events }
}

fn acquire_device_lock(paths: &StorePaths, device: ConnectionId) -> Result<std::fs::File, String> {
    let lock_dir = paths.root.join("runtime/locks");
    std::fs::create_dir_all(&lock_dir).map_err(|_| "无法创建注册锁目录")?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_dir.join(format!("{}.lock", device)))
        .map_err(|_| "无法打开设备锁")?;
    lock.try_lock()
        .map_err(|_| "另一 RV 进程正在使用此手机注册")?;
    Ok(lock)
}
pub fn abandon(paths: &StorePaths, device: ConnectionId, id: &str) -> Result<(), String> {
    let _reservation = crate::DeviceReservation::acquire(device)?;
    let _lock = acquire_device_lock(paths, device)?;
    paths
        .abandon_registration_run(id, device)
        .map_err(|_| "无法放弃原执行记录".into())
}
/// Reconcile only a durably completed, readback-verified checkpoint. No phone calls.
pub fn reconcile_completed_run(
    paths: &StorePaths,
    device: ConnectionId,
    id: &str,
) -> Result<(), String> {
    let _reservation = crate::DeviceReservation::acquire(device)?;
    let _lock = acquire_device_lock(paths, device)?;
    let run = paths
        .registration_runs()
        .map_err(|_| "无法读取执行记录")?
        .into_iter()
        .find(|run| run.id == id && run.device_id == device.to_string() && run.has_checkpoint)
        .ok_or("没有可核对的原检查点")?;
    let checkpoint = paths
        .registration_checkpoint(&run.id)
        .map_err(|_| "无法读取检查点")?;
    if !completed_checkpoint(&checkpoint) {
        return Err("检查点缺少已验证的完成回执".into());
    }
    paths.record_registration_result(id, &json!({"status":"completed","phase":"done",
        "timestamp":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()}))
        .map_err(|_| "无法保存完成状态".into())
}
fn checkpoint_at_node(mut checkpoint: Value, graph: &Value, id: &str) -> Result<Value, String> {
    if matches!(checkpoint["state"].as_str(), Some("done" | "discarded")) {
        return Err("原执行记录已结束".into());
    }
    let node = graph["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|node| node["id"] == id && node["parent"].is_string() && node["final"] != true)
        .ok_or("所选恢复节点不存在")?;
    let phase = node["value"].as_str().ok_or("恢复节点缺少状态值")?;
    let data = checkpoint["data"]
        .as_object_mut()
        .ok_or("检查点数据格式无效")?;
    // These are the existing engine resume routes: submitted native actions
    // resume their saved operation, never create a second submission.
    let has_operation = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty())
    };
    let permitted = match phase {
        "backup_submit" | "backup_wait" => has_operation("backup_operation_id"),
        "discard_submit" | "discard_wait" => has_operation("discard_operation_id"),
        "prepare_resetwait" | "prepare_resetsettle" | "prepare_resetretry" => {
            has_operation("reset_operation_id")
        }
        "prepare_resetsubmit" => {
            has_operation("reset_operation_id")
                || (data.get("recovery_restore_completed") == Some(&json!(true))
                    && has_operation("recovery_restore_operation_id")
                    && data.get("intents").and_then(|v| v.get("reset")) != Some(&json!(true)))
        }
        "prepare_ipsubmit" | "prepare_ipwait" => {
            data.get("intents").and_then(|v| v.get("ip_change")) == Some(&json!(true))
        }
        "register_launch" => {
            data.get("failure").and_then(|v| v.get("code"))
                != Some(&json!("launch_restart_exhausted"))
        }
        "register_email_back" => {
            data.get("failure").and_then(|v| v.get("code")) != Some(&json!("email_taken"))
        }
        _ => true,
    };
    if !permitted {
        return Err("该节点缺少原引擎所需的操作记录，请选择定位或检查节点".into());
    }
    data.insert("resume_state".into(), json!(phase));
    for key in ["query_retries", "ocr_recoveries"] {
        let counters = data
            .entry(key)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or("检查点重试计数格式无效")?;
        counters.insert(phase.into(), json!(0));
    }
    checkpoint["state"] = json!("blocked");
    checkpoint["configuration"] = json!(["blocked"]);
    Ok(checkpoint)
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
    let _device_lock = acquire_device_lock(paths, request.device_id)?;
    let _runtime_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.root.join("runtime/environment.lock"))
        .map_err(|_| "无法打开运行环境锁")?;
    _runtime_lock
        .try_lock_shared()
        .map_err(|_| "另一个 RV 正在准备注册环境，请稍后重试")?;
    let ready = paths
        .registration_environment()
        .map_err(|_| "无法读取运行环境配置")?;
    if ready.runtime_id.is_empty() || ready.runtime_id != env.runtime_id {
        return Err("运行环境尚未准备或已更新，请刷新并重新校验环境".into());
    }
    if !request.resume {
        if !matches!(request.email.imported_status.as_str(), "待注册" | "未使用") {
            return Err("此邮箱在导入清单中已使用".into());
        }
        paths
            .validate_registration_start(request.device_id, &request.email.id)
            .map_err(|e| e.to_string())?;
    }
    let graph = environment::inspect(paths, env)?;
    if stop.load(Ordering::Acquire) {
        return Err("已取消".into());
    }
    let mut selected_checkpoint = None;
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
        let checkpoint = paths
            .registration_checkpoint(&request.run_id)
            .map_err(|_| "无法读取原检查点")?;
        validate_checkpoint_network(&checkpoint)?;
        if let Some(node) = &request.resume_at {
            selected_checkpoint = Some(checkpoint_at_node(checkpoint, &graph, node)?);
        }
    } else {
        if request.resume_at.is_some() {
            return Err("选择恢复节点需要原检查点".into());
        }
        if request.email.imported_status != "待注册" && request.email.imported_status != "未使用"
        {
            return Err("导入清单标记此邮箱已使用，不能重新注册".into());
        }
        paths
            .validate_registration_start(request.device_id, &request.email.id)
            .map_err(|e| e.to_string())?;
    }
    let change_url = validate_change_url(&request.change_url)?;
    if request
        .start_at
        .as_deref()
        .is_some_and(|node| node != "prepare_ipbaseline")
        || (request.resume && request.start_at.is_some())
    {
        return Err("不支持从此节点新建任务，请使用原检查点恢复".into());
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
    if let Some(checkpoint) = selected_checkpoint {
        paths
            .save_registration_checkpoint(&request.run_id, &checkpoint)
            .map_err(|_| "无法保存所选恢复节点".to_owned())?;
    }
    let mut child = environment::python_command(paths)
        .args(["-u", "-m", "vinted.rv_bridge"])
        .current_dir(environment::runtime_project(paths))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("无法启动 Python 注册进程：{error}"))?;
    let input = Arc::new(Mutex::new(
        child.stdin.take().ok_or("Python 输入管道不可用")?,
    ));
    let items=jobs.iter().map(|job|json!({"run_id":job.run_id,"resume":job.resume,
        "start_at":if job.run_id == request.run_id {request.start_at.as_deref()} else {None},
        "inputs":{"email":job.email.email,"username":job.email.username,"password":job.email.password,"code_url":job.email.code_url,"change_url":change_url,"skip_ip_rotation":false}})).collect::<Vec<_>>();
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
                .map_err(|error| if error.kind() == std::io::ErrorKind::InvalidData {
                    "Python 进度管道不是 UTF-8 编码"
                } else {
                    "Python 进度管道断开"
                })?;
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
                    handle_rpc(paths, &request, job, &message, events, cursor, jobs.len())
                };
                if result.is_ok() && message["method"] == "account_result" {
                    settled.insert(job.run_id.clone());
                    if rv_core::registration::is_settled(&message["value"])
                        && cursor + 1 < jobs.len()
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
        return Err(format!("Python 进程异常退出（{status}），保留原检查点"));
    }
    let (terminal_id, mut terminal) = terminal.ok_or("Python 进程未返回最终结果，保留原检查点")?;
    if cleanup_failed.load(Ordering::Acquire) {
        terminal["cleanup_warning"] = json!("锁屏或断开连接失败");
    }
    terminal = terminal_projection(paths, &terminal_id, terminal)?;
    paths
        .record_registration_result(&terminal_id, &terminal)
        .map_err(|_| "无法保存最终结果，保留原检查点")?;
    let _ = events.send(json!({"type":"result","run_id":terminal_id,"value":terminal}));
    Ok(())
}

fn terminal_projection(paths: &StorePaths, id: &str, reported: Value) -> Result<Value, String> {
    let prior = paths
        .registration_runs()
        .map_err(|_| "无法核对已保存的注册结果")?
        .into_iter()
        .find(|run| run.id == id);
    let committed_completed = prior
        .as_ref()
        .is_some_and(|run| !run.has_checkpoint && run.projection["status"] == "completed");
    let committed = prior.as_ref().is_some_and(|run| {
        !run.has_checkpoint && rv_core::registration::email_already_registered(&run.projection)
    });
    let prior = prior
        .filter(|run| !run.has_checkpoint)
        .map(|run| run.projection);
    let mut value = reconcile_terminal(prior, reported);
    if value["status"] == "blocked" {
        if let Ok(checkpoint) = paths.registration_checkpoint(id) {
            if completed_checkpoint(&checkpoint) {
                value = json!({"status":"completed","phase":"done","timestamp":value["timestamp"],
                    "cleanup_warning":"已按保存的备份回执确认完成，后续进程发生异常"});
            }
        }
    }
    if value["status"] == "completed" && !committed_completed {
        let checkpoint = paths
            .registration_checkpoint(id)
            .map_err(|_| "完成结果缺少原检查点")?;
        if !completed_checkpoint(&checkpoint) {
            return Err("完成结果缺少已验证的备份回执，保留检查点".into());
        }
    }
    if rv_core::registration::email_already_registered(&value) && !committed {
        let checkpoint = paths
            .registration_checkpoint(id)
            .map_err(|_| "无法核对邮箱已注册检查点")?;
        validate_email_rejection_checkpoint(&checkpoint)?;
    }
    Ok(value)
}

fn reconcile_terminal(prior: Option<Value>, reported: Value) -> Value {
    if let Some(mut prior) = prior.filter(|value| rv_core::registration::is_settled(&value)) {
        if reported["status"] != prior["status"] || !rv_core::registration::is_settled(&reported) {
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
/// Validate syntax only; entering a URL must never trigger a network request.
pub fn validate_change_url(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("请填写换 IP URL".into());
    }
    let authority_has_userinfo = value.split_once("://").is_some_and(|(_, rest)| {
        rest.split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .contains('@')
    });
    let valid = !authority_has_userinfo
        && url::Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        });
    if !valid {
        return Err("换 IP URL 需为有效 HTTP(S) 地址，不能包含用户名、密码或片段".into());
    }
    Ok(value.to_owned())
}
fn validate_checkpoint_network(checkpoint: &Value) -> Result<(), String> {
    match checkpoint["inputs"]["skip_ip_rotation"].as_bool() {
        Some(true) => Ok(()),
        Some(false) | None
            if checkpoint["inputs"]["skip_ip_rotation"].is_null()
                || checkpoint["inputs"]["skip_ip_rotation"] == false =>
        {
            let url = checkpoint["inputs"]["change_url"].as_str().unwrap_or("");
            if validate_change_url(url)?.is_empty() {
                return Err("原检查点缺少换 IP URL，无法恢复".into());
            }
            Ok(())
        }
        _ => Err("原检查点网络配置无效，无法恢复".into()),
    }
}
fn completed_checkpoint(checkpoint: &Value) -> bool {
    checkpoint["state"] == "done"
        && checkpoint["data"]["completed"] == true
        && checkpoint["data"]["backup"]["operation_completed"] == true
        && checkpoint["data"]["backup"]["readback_verified"] == true
}
fn validate_email_rejection_checkpoint(checkpoint: &Value) -> Result<(), String> {
    let failure = &checkpoint["data"]["failure"];
    if checkpoint["state"] != "blocked"
        || checkpoint["data"]["resume_state"] != "register_email_back"
        || failure["code"] != "email_taken"
        || failure["phase"] != "register_email_back"
        || failure["outcome_unknown"] != false
        || !matches!(
            failure["observed_page"].as_str(),
            Some("welcome" | "email_choice")
        )
    {
        return Err("邮箱已注册结果缺少返回注册入口的确认，保留检查点".into());
    }
    Ok(())
}
fn handle_rpc(
    paths: &StorePaths,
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
                checkpoint["rv_batch"] = json!({"emails":request.batch_emails,"device_id":request.device_id.to_string(),"import_batch_id":request.import_batch_id});
            }
            if job.resume {
                paths.save_registration_checkpoint(id, &checkpoint)
            } else {
                paths.begin_registration_checkpoint(
                    id,
                    request.device_id,
                    &job.email.id,
                    "",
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
                .claim_registration_ip(ip, "", id)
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
            if (value["status"] == "completed" && !completed_checkpoint(&checkpoint))
                || (value["status"] == "discarded"
                    && (checkpoint["state"] != "discarded"
                        || checkpoint["data"]["discard_result"]["verified"] != true
                        || checkpoint["data"]["discard_result"]["backup_created"] != false))
            {
                return Err("终态与检查点不一致".into());
            }
            if rv_core::registration::email_already_registered(&value) {
                validate_email_rejection_checkpoint(&checkpoint)?;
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
        if matches!(
            error["observed_page"].as_str(),
            Some(
                "unknown"
                    | "form"
                    | "verification"
                    | "welcome"
                    | "email_choice"
                    | "cookies"
                    | "onboarding"
                    | "home"
                    | "profile"
                    | "save_password"
                    | "phone_required"
                    | "validation_error"
                    | "email_taken"
                    | "account_blocked"
                    | "ip_blocked"
            )
        ) {
            safe["observed_page"] = error["observed_page"].clone();
        }
        if let Some(count) = error["ocr_observations"].as_u64() {
            safe["ocr_observations"] = json!(count);
        }
        out["error"] = safe;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_node_updates_only_resume_position_and_its_read_budgets() {
        let graph = json!({"nodes":[
            {"id":"register","value":"register","parent":null,"final":false},
            {"id":"focus","value":"register_username_focus","parent":"register","final":false},
            {"id":"done","value":"done","parent":null,"final":true}
        ]});
        let original = json!({"state":"blocked","configuration":["blocked"],
            "inputs":{"password":"fixture-password"},
            "data":{"resume_state":"register_password","failure":{"code":"stage_timeout"},
                "query_retries":{"register_username_focus":3,"register_password":2},
                "ocr_recoveries":{"register_username_focus":3},
                "intents":{"fill_username":true,"backup":true},"ack":{"username":true},
                "backup_operation_id":"fixture-operation"}});
        let actual = checkpoint_at_node(original.clone(), &graph, "focus").unwrap();
        assert_eq!(actual["data"]["resume_state"], "register_username_focus");
        assert_eq!(actual["state"], "blocked");
        assert_eq!(actual["configuration"], json!(["blocked"]));
        assert_eq!(actual["inputs"], original["inputs"]);
        for key in ["intents", "ack", "backup_operation_id"] {
            assert_eq!(actual["data"][key], original["data"][key]);
        }
        assert_eq!(
            actual["data"]["query_retries"]["register_username_focus"],
            0
        );
        assert_eq!(actual["data"]["query_retries"]["register_password"], 2);
        assert_eq!(
            actual["data"]["ocr_recoveries"]["register_username_focus"],
            0
        );
        assert_eq!(actual["data"]["failure"], original["data"]["failure"]);
        for node in ["missing", "register", "done"] {
            assert!(checkpoint_at_node(original.clone(), &graph, node).is_err());
        }
        let mut completed = original;
        completed["state"] = json!("done");
        assert!(checkpoint_at_node(completed, &graph, "focus").is_err());
    }
    #[test]
    fn selected_native_wait_requires_receipt_and_keeps_failed_reset_context() {
        let graph = json!({"nodes":[
            {"id":"backup_submit","value":"backup_submit","parent":"backup","final":false},
            {"id":"prepare_resetwait","value":"prepare_resetwait","parent":"preparation","final":false}
        ]});
        let cp = json!({"state":"blocked","data":{"resume_state":"register_username","intents":{},"ack":{}}});
        assert!(checkpoint_at_node(cp.clone(), &graph, "backup_submit").is_err());
        let mut receipt = cp.clone();
        receipt["data"]["backup_operation_id"] = json!("fixture-operation");
        assert!(checkpoint_at_node(receipt, &graph, "backup_submit").is_ok());
        let mut reset = cp;
        reset["data"]["reset_operation_id"] = json!("fixture-reset");
        reset["data"]["failure"] = json!({"code":"operation_failed","outcome_unknown":false});
        let actual = checkpoint_at_node(reset.clone(), &graph, "prepare_resetwait").unwrap();
        assert_eq!(actual["data"]["failure"], reset["data"]["failure"]);
    }
    #[test]
    fn completed_backup_accepts_sdk_receipt_without_legacy_verified_field() {
        let mut cp = json!({"state":"done","data":{"completed":true,"backup":{
            "operation_completed":true,"readback_verified":true
        }}});
        assert!(completed_checkpoint(&cp));
        cp["data"]["backup"]["readback_verified"] = json!(false);
        assert!(!completed_checkpoint(&cp));
        cp["data"]["backup"] = json!({"verified":true});
        assert!(!completed_checkpoint(&cp));
    }
    #[test]
    fn durable_completed_receipt_recovers_bridge_failure_without_resubmission() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let email = Email {
            id: "mail".into(),
            email: "fixture@example.test".into(),
            username: "maple123".into(),
            password: None,
            rules: Default::default(),
            code_url: "https://example.test/code".into(),
            imported_status: "待注册".into(),
        };
        paths.import_registration_emails(&[email]).unwrap();
        let device = ConnectionId::new();
        let cp = json!({"state":"done","data":{"completed":true,"backup":{
            "operation_completed":true,"readback_verified":true}}});
        paths
            .begin_registration_checkpoint("run", device, "mail", "", &cp)
            .unwrap();
        let mut unverified = cp.clone();
        unverified["data"]["backup"]["readback_verified"] = json!(false);
        paths
            .save_registration_checkpoint("run", &unverified)
            .unwrap();
        assert!(
            terminal_projection(&paths, "run", json!({"status":"completed","phase":"done"}))
                .is_err()
        );
        assert!(reconcile_completed_run(&paths, device, "run").is_err());
        assert!(paths.registration_runs().unwrap()[0].has_checkpoint);
        paths.save_registration_checkpoint("run", &cp).unwrap();
        let result = terminal_projection(
            &paths,
            "run",
            json!({"status":"blocked","phase":"bridge",
            "error":{"code":"bridge_failed","exception_type":"CheckpointError"}}),
        )
        .unwrap();
        assert_eq!(result["status"], "completed");
        assert!(reconcile_completed_run(&paths, ConnectionId::new(), "run").is_err());
        reconcile_completed_run(&paths, device, "run").unwrap();
        let run = paths.registration_runs().unwrap().pop().unwrap();
        assert_eq!(run.projection["status"], "completed");
        assert!(!run.has_checkpoint);
    }
    #[test]
    fn final_only_email_rejection_cannot_retire_unverified_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let email = Email {
            id: "mail".into(),
            email: "fixture@example.test".into(),
            username: "maple123".into(),
            password: None,
            rules: Default::default(),
            code_url: "https://example.test/code".into(),
            imported_status: "待注册".into(),
        };
        paths.import_registration_emails(&[email]).unwrap();
        let mut checkpoint = json!({"state":"blocked","data":{"resume_state":"register_email_back","failure":{
            "phase":"register_email_back","code":"email_taken","outcome_unknown":false,"observed_page":"email_taken"}}});
        paths
            .begin_registration_checkpoint("run", ConnectionId::new(), "mail", "", &checkpoint)
            .unwrap();
        let reported = json!({"status":"blocked","phase":"blocked","resume_state":"register_email_back",
            "error":{"code":"email_taken","outcome_unknown":false}});
        assert!(terminal_projection(&paths, "run", reported.clone()).is_err());
        assert!(paths.registration_runs().unwrap()[0].has_checkpoint);
        checkpoint["data"]["failure"]["observed_page"] = json!("welcome");
        paths
            .save_registration_checkpoint("run", &checkpoint)
            .unwrap();
        let confirmed = terminal_projection(&paths, "run", reported).unwrap();
        paths.record_registration_result("run", &confirmed).unwrap();
        assert!(!paths.registration_runs().unwrap()[0].has_checkpoint);
        let late = terminal_projection(&paths, "run", json!({"status":"blocked","phase":"bridge"}))
            .unwrap();
        assert!(rv_core::registration::email_already_registered(&late));
    }
    #[test]
    fn registered_email_requires_a_known_return_to_entry_checkpoint() {
        let valid = json!({"state":"blocked","data":{"resume_state":"register_email_back","failure":{
            "phase":"register_email_back","code":"email_taken","outcome_unknown":false,"observed_page":"welcome"}}});
        assert!(validate_email_rejection_checkpoint(&valid).is_ok());
        for (field, value) in [
            ("observed_page", json!("email_taken")),
            ("outcome_unknown", json!(true)),
            ("phase", json!("register_submitted")),
        ] {
            let mut invalid = valid.clone();
            invalid["data"]["failure"][field] = value;
            assert!(validate_email_rejection_checkpoint(&invalid).is_err());
        }
        let prior = json!({"status":"blocked","phase":"blocked","resume_state":"register_email_back",
            "error":{"code":"email_taken","outcome_unknown":false}});
        let result = reconcile_terminal(
            Some(prior),
            json!({"status":"blocked","phase":"bridge","error":{"code":"bridge_failed"}}),
        );
        assert!(rv_core::registration::email_already_registered(&result));
        assert!(result["cleanup_warning"].is_string());
    }
    #[test]
    fn change_url_requires_http_action_without_requesting_it() {
        assert!(validate_change_url("  ").is_err());
        let action = "https://example.com/rotate?token=test&zone=fr";
        assert_eq!(validate_change_url(&format!(" {action} ")).unwrap(), action);
        for invalid in [
            "garbage",
            "ftp://example.com",
            "https://user:pass@example.com",
            "https://@example.com",
            "https://example.com/#fragment",
        ] {
            assert!(validate_change_url(invalid).is_err());
        }
    }
    #[test]
    fn resume_preserves_original_network_policy() {
        assert!(validate_checkpoint_network(&json!({"inputs":{"skip_ip_rotation":true}})).is_ok());
        assert!(
            validate_checkpoint_network(&json!({"inputs":{
                "skip_ip_rotation":false,"change_url":"https://example.com/rotate?key=test"
            }}))
            .is_ok()
        );
        for inputs in [
            json!({}),
            json!({"skip_ip_rotation":false}),
            json!({"skip_ip_rotation":"true"}),
        ] {
            assert!(validate_checkpoint_network(&json!({"inputs":inputs})).is_err());
        }
    }
    #[test]
    fn legacy_proxy_selection_is_ignored_in_environment_config() {
        let env: Environment =
            serde_json::from_value(json!({"uv":"", "project":"", "proxy_id":"old-proxy"})).unwrap();
        assert!(serde_json::to_value(env).unwrap().get("proxy_id").is_none());
    }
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
        let child = Arc::new(Mutex::new(std::process::Command::new("sleep").arg("30").spawn().unwrap()));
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
    fn progress_preserves_safe_page_diagnostics_without_raw_ocr() {
        let safe = sanitize(
            &json!({"error":{"code":"stage_timeout","observed_page":"unknown","ocr_observations":71,"ocr_text":"private fixture"}}),
        );
        assert_eq!(safe["error"]["observed_page"], "unknown");
        assert_eq!(safe["error"]["ocr_observations"], 71);
        assert!(!safe.to_string().contains("private"));
        let unsafe_input = sanitize(
            &json!({"error":{"observed_page":"https://private.test","ocr_observations":"private"}}),
        );
        assert!(!unsafe_input.to_string().contains("private"));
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
