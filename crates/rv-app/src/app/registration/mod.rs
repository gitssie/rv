//! Native projection of the Python engine. No registration routing lives here.
mod settings;
mod view;
use super::AddressBookApp;
use gpui::*;
use gpui_component::select::SelectState;
use rv_core::{
    registration::{Email, Environment, Run},
    workspace::WorkspaceStore,
};
use serde_json::Value;
use std::{sync::atomic::Ordering, time::Duration};

pub(super) struct RegistrationState {
    pub open: bool,
    pub loading: bool,
    pub environment_busy: bool,
    pub environment_operation: Option<rv_registration::environment::Operation>,
    pub environment_progress: Option<rv_registration::environment::Progress>,
    pub uv_version: Option<String>,
    pub environment: Environment,
    pub environment_revision: String,
    pub graph: Option<Value>,
    pub emails: Vec<Email>,
    pub runs: Vec<Run>,
    pub selected_email: Option<String>,
    pub events: Vec<Value>,
    pub expanded: Option<String>,
    pub selected_node: Option<String>,
    pub error: Option<String>,
    pub environment_message: Option<String>,
    pub proxies: Vec<(String, String)>,
    pub proxy_select: Entity<SelectState<Vec<String>>>,
    pub execution: Option<rv_registration::runner::Execution>,
    pub active_run: Option<String>,
    pub active_device: Option<rv_core::ConnectionId>,
    pub batch_pending: Vec<String>,
    pub batch_emails: Vec<String>,
    pub batch_device: Option<rv_core::ConnectionId>,
    pub batch_total: usize,
    pub batch_finished: usize,
    pub execution_jobs: std::collections::HashMap<String, String>,
    pub sequence: u64,
    pub stopping: bool,
    pub emails_scroll: UniformListScrollHandle,
}
impl RegistrationState {
    pub fn new(window: &mut Window, cx: &mut Context<AddressBookApp>) -> Self {
        Self {
            open: false,
            loading: false,
            environment_busy: false,
            environment_operation: None,
            environment_progress: None,
            uv_version: None,
            environment: Default::default(),
            environment_revision: String::new(),
            graph: None,
            emails: vec![],
            runs: vec![],
            selected_email: None,
            events: vec![],
            expanded: None,
            selected_node: None,
            error: None,
            environment_message: None,
            proxies: vec![],
            proxy_select: cx.new(|cx| SelectState::new(Vec::<String>::new(), None, window, cx)),
            execution: None,
            active_run: None,
            active_device: None,
            batch_pending: vec![],
            batch_emails: vec![],
            batch_device: None,
            batch_total: 0,
            batch_finished: 0,
            execution_jobs: Default::default(),
            sequence: 0,
            stopping: false,
            emails_scroll: UniformListScrollHandle::default(),
        }
    }
    pub fn selected_run(&self) -> Option<&Run> {
        self.runs
            .iter()
            .rev()
            .find(|r| Some(&r.email_id) == self.selected_email.as_ref())
    }
    pub fn batch_candidates(&self, device: rv_core::ConnectionId) -> Vec<Email> {
        if self.batch_device == Some(device) && !self.batch_pending.is_empty() {
            self.batch_pending
                .iter()
                .filter_map(|id| {
                    self.emails
                        .iter()
                        .find(|email| &email.id == id && self.email_unused(email))
                })
                .cloned()
                .collect()
        } else {
            self.emails
                .iter()
                .filter(|email| self.email_unused(email))
                .cloned()
                .collect()
        }
    }
    pub fn email_unused(&self, email: &Email) -> bool {
        matches!(email.imported_status.as_str(), "待注册" | "未使用")
            && !self.runs.iter().any(|run| run.email_id == email.id)
    }
    pub fn current(&self) -> Option<&Value> {
        self.selected_run().map(|r| &r.projection)
    }
}
impl Drop for RegistrationState {
    fn drop(&mut self) {
        if let Some(operation) = &self.environment_operation {
            operation.cancel.store(true, Ordering::Release);
        }
        if let Some(execution) = &self.execution {
            execution.stop.store(true, Ordering::Release);
        }
    }
}
impl AddressBookApp {
    pub(super) fn open_registration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_modal(cx);
        self.registration.open = !self.registration.open;
        if self.registration.open {
            self.settings.page = None;
            if self.selected.is_none() {
                self.selected = self.book.connections().first().map(|d| d.id);
            }
            self.load_registration(window, cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }
    pub(super) fn load_registration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.registration.loading || self.registration.environment_busy {
            return;
        }
        self.registration.loading = true;
        self.registration.sequence += 1;
        let seq = self.registration.sequence;
        let selected_device = self.selected;
        let paths = self.book.paths().clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    paths.initialize_registration().map_err(|e| e.to_string())?;
                    let env = paths
                        .registration_environment()
                        .map_err(|e| e.to_string())?;
                    let emails = paths.registration_emails().map_err(|e| e.to_string())?;
                    let runs = paths.registration_runs().map_err(|e| e.to_string())?;
                    let proxies = WorkspaceStore::open(&paths)
                        .and_then(|s| s.proxies())
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .map(|p| (p.id, p.name))
                        .collect::<Vec<_>>();
                    let graph = rv_registration::environment::inspect(&paths, &env);
                    let pending = runs.iter().rev().find(|run| {
                        selected_device.is_some_and(|id| run.device_id == id.to_string())
                            && (run.has_checkpoint
                                || run.batch.as_ref().is_some_and(|batch| {
                                    batch["emails"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(Value::as_str)
                                        .any(|id| {
                                            !runs.iter().any(|r| {
                                                r.email_id == id
                                                    && matches!(
                                                        r.projection["status"].as_str(),
                                                        Some("completed" | "discarded")
                                                    )
                                            })
                                        })
                                }))
                    });
                    let batch = pending
                        .map(|run| (run.email_id.clone(), run.batch.clone().unwrap_or_default()));
                    Ok::<_, String>((env, emails, runs, proxies, graph, batch))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let device_matches = this.selected == selected_device;
                let state = &mut this.registration;
                if state.sequence != seq {
                    return;
                }
                state.loading = false;
                match result {
                    Ok((env, emails, runs, proxies, graph, batch)) => {
                        state.environment_revision = env.runtime_id.clone();
                        state.environment = env;
                        state.emails = emails;
                        state.runs = runs;
                        state.proxies = proxies;
                        let labels = state
                            .proxies
                            .iter()
                            .map(|(id, name)| format!("{name} · {}", &id[..id.len().min(8)]))
                            .collect::<Vec<_>>();
                        let selection = state
                            .proxies
                            .iter()
                            .position(|(id, _)| id == &state.environment.proxy_id);
                        state.proxy_select.update(cx, |s, cx| {
                            s.set_items(labels.clone(), window, cx);
                            if let Some(index) = selection {
                                s.set_selected_value(&labels[index], window, cx);
                            }
                        });
                        match graph {
                            Ok(g) => {
                                state.graph = Some(g);
                                state.environment_message = Some("环境已校验".into());
                            }
                            Err(e) => {
                                state.graph = None;
                                state.environment_message = Some(e);
                            }
                        }
                        if !state
                            .emails
                            .iter()
                            .any(|e| Some(&e.id) == state.selected_email.as_ref())
                        {
                            state.selected_email = state.emails.first().map(|e| e.id.clone());
                        }
                        if state.execution.is_none() && device_matches {
                            if let Some((email_id, batch)) = batch {
                                state.batch_pending.clear();
                                state.batch_emails.clear();
                                state.batch_total = 0;
                                state.batch_finished = 0;
                                state.batch_device = None;
                                state.selected_email = Some(email_id);
                                if batch["device_id"].as_str()
                                    == selected_device.map(|id| id.to_string()).as_deref()
                                {
                                    state.batch_emails = batch["emails"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect();
                                    state.batch_pending = state
                                        .batch_emails
                                        .iter()
                                        .filter(|id| {
                                            !state.runs.iter().any(|r| {
                                                &r.email_id == *id
                                                    && matches!(
                                                        r.projection["status"].as_str(),
                                                        Some("completed" | "discarded")
                                                    )
                                            })
                                        })
                                        .cloned()
                                        .collect();
                                    state.batch_total = state.batch_emails.len();
                                    state.batch_finished =
                                        state.batch_total - state.batch_pending.len();
                                    state.batch_device = selected_device;
                                    if !state.runs.iter().any(|r| {
                                        Some(&r.email_id) == state.selected_email.as_ref()
                                            && r.has_checkpoint
                                    }) {
                                        if let Some(next) = state.batch_pending.first() {
                                            state.selected_email = Some(next.clone());
                                        }
                                    }
                                }
                            }
                        }
                        state.error = None;
                    }
                    Err(error) => state.error = Some(error),
                }
                this.load_registration_events(cx);
                if !device_matches && this.registration.open {
                    this.load_registration(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn load_registration_events(&mut self, cx: &mut Context<Self>) {
        let id = self.registration.selected_run().map(|r| r.id.clone());
        self.registration.events.clear();
        let Some(id) = id else {
            return;
        };
        let paths = self.book.paths().clone();
        cx.spawn(async move |this, cx| {
            let run_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { paths.registration_events(&run_id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.registration.selected_run().is_some_and(|r| r.id == id)
                    && this.registration.execution.is_none()
                {
                    match result {
                        Ok(events) => this.registration.events = events,
                        Err(e) => this.registration.error = Some(e.to_string()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn import_registration(&mut self, cx: &mut Context<Self>) {
        if self.registration.execution.is_some() || self.registration.loading || self.read_only {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("导入邮箱文本".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picker.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| {
                        this.registration.loading = true;
                        let paths = this.book.paths().clone();
                        cx.spawn(async move |this, cx| {
                            let result = cx
                                .background_executor()
                                .spawn(async move {
                                    use std::io::Read;
                                    let file = std::fs::File::open(path)
                                        .map_err(|_| "无法读取邮箱文件")?;
                                    let mut text = String::new();
                                    file.take(2 * 1024 * 1024 + 1)
                                        .read_to_string(&mut text)
                                        .map_err(|_| "邮箱文件必须为 UTF-8 文本")?;
                                    let emails = rv_registration::import::emails(&text)?;
                                    paths
                                        .import_registration_emails(&emails)
                                        .map_err(|e| e.to_string())?;
                                    paths.registration_emails().map_err(|e| e.to_string())
                                })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.registration.loading = false;
                                match result {
                                    Ok(rows) => {
                                        this.registration.emails = rows;
                                        this.registration.error = None;
                                        if this.registration.selected_email.is_none() {
                                            this.registration.selected_email = this
                                                .registration
                                                .emails
                                                .first()
                                                .map(|e| e.id.clone());
                                        }
                                    }
                                    Err(e) => this.registration.error = Some(e),
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
    fn start_registration(&mut self, resume: bool, cx: &mut Context<Self>) {
        self.start_registration_with(resume, false, cx);
    }
    fn start_registration_with(&mut self, resume: bool, batch: bool, cx: &mut Context<Self>) {
        if self.read_only
            || self.registration.execution.is_some()
            || self.registration.loading
            || self.registration.environment_busy
        {
            return;
        }
        let result = (|| {
            if self.registration.graph.is_none() {
                return Err("请先在 Python 环境设置中初始化并校验环境".to_owned());
            }
            if !resume && self.registration.environment.proxy_id.is_empty() {
                return Err("请先在环境设置选择手机实际使用的代理出口".into());
            }
            let device = self
                .selected
                .and_then(|id| self.book.get(id))
                .cloned()
                .ok_or("请先选择手机")?;
            if device.view_only {
                return Err("所选手机为只读模式".into());
            }
            if !self.phone_online(device.id, cx) {
                return Err("手机尚未通过 ZXTouch 认证".into());
            }
            for view in self
                .home
                .controls
                .get(&device.id)
                .map(|c| &c.view)
                .into_iter()
                .cloned()
                .chain(
                    self.home
                        .sessions
                        .get(&device.id)
                        .and_then(|s| s.view.upgrade()),
                )
            {
                if !view.read(cx).registration_can_start() {
                    return Err("请先完成当前手机操作".into());
                }
            }
            let batch_candidates = self.registration.batch_candidates(device.id);
            let email = if batch {
                batch_candidates.first()
            } else {
                self.registration
                    .emails
                    .iter()
                    .find(|e| Some(&e.id) == self.registration.selected_email.as_ref())
            }
            .cloned()
            .ok_or("没有可执行的邮箱，请先导入未使用的邮箱")?;
            let run = self
                .registration
                .runs
                .iter()
                .rev()
                .find(|r| r.email_id == email.id);
            let id = if resume {
                let run = run.ok_or("没有原执行记录")?;
                if run.device_id != device.id.to_string() || !run.has_checkpoint {
                    return Err("请选回原手机，且必须存在原检查点".into());
                }
                run.id.clone()
            } else {
                if run.is_some() {
                    return Err("此邮箱已有执行记录，请尝试原检查点恢复".into());
                }
                if self.registration.runs.iter().any(|r| {
                    r.device_id == device.id.to_string()
                        && (r.has_checkpoint
                            || !matches!(
                                r.projection["status"].as_str(),
                                Some("completed" | "discarded")
                            ))
                }) {
                    return Err("此手机有未完成注册，请先处理原记录".into());
                }
                uuid::Uuid::new_v4().to_string()
            };
            let reservation = rv_registration::DeviceReservation::acquire(device.id)?;
            let following = if batch {
                batch_candidates
                    .into_iter()
                    .filter(|e| e.id != email.id)
                    .collect::<Vec<_>>()
            } else if resume
                && self.registration.batch_device == Some(device.id)
                && self.registration.batch_pending.contains(&email.id)
            {
                self.registration
                    .batch_pending
                    .iter()
                    .filter(|id| *id != &email.id)
                    .filter_map(|id| {
                        self.registration
                            .emails
                            .iter()
                            .find(|e| &e.id == id && self.registration.email_unused(e))
                    })
                    .cloned()
                    .collect::<Vec<_>>()
            } else {
                vec![]
            };
            Ok((device, email, id, reservation, following))
        })();
        let (device, email, id, reservation, following) = match result {
            Ok(v) => v,
            Err(e) => {
                self.registration.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.registration.selected_email = Some(email.id.clone());
        let following = following
            .into_iter()
            .map(|email| rv_registration::runner::Job {
                run_id: uuid::Uuid::new_v4().to_string(),
                email,
                resume: false,
            })
            .collect::<Vec<_>>();
        if batch
            && (self.registration.batch_device != Some(device.id)
                || self.registration.batch_pending.is_empty())
        {
            self.registration.batch_pending = std::iter::once(email.id.clone())
                .chain(following.iter().map(|job| job.email.id.clone()))
                .collect();
            self.registration.batch_emails = self.registration.batch_pending.clone();
            self.registration.batch_total = self.registration.batch_pending.len();
            self.registration.batch_finished = 0;
            self.registration.batch_device = Some(device.id);
        } else if (!resume && !batch)
            || self.registration.batch_device != Some(device.id)
            || !self.registration.batch_pending.contains(&email.id)
        {
            self.registration.batch_pending.clear();
            self.registration.batch_emails.clear();
            self.registration.batch_total = 0;
            self.registration.batch_finished = 0;
            self.registration.batch_device = None;
        }
        self.registration.execution_jobs = std::iter::once((id.clone(), email.id.clone()))
            .chain(
                following
                    .iter()
                    .map(|job| (job.run_id.clone(), job.email.id.clone())),
            )
            .collect();
        self.registration.events.clear();
        let paths = self.book.paths().clone();
        let env = self.registration.environment.clone();
        self.registration.error = None;
        self.registration.stopping = false;
        self.registration.active_run = Some(id.clone());
        self.registration.active_device = Some(device.id);
        // Credentials are read off the UI thread and never placed in the view.
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancel.clone();
        let selected_id = device.id;
        let batch_emails = self.registration.batch_emails.clone();
        std::thread::spawn(move || {
            let result = paths
                .load_password(device.id)
                .map_err(|_| "无法读取已保存的手机密码".to_owned())
                .and_then(|p| p.ok_or("手机未保存密码，请在设备配置中保存后重试".into()));
            match result {
                Ok(password) => {
                    let execution = rv_registration::runner::spawn(
                        paths,
                        env,
                        rv_registration::runner::Request {
                            device_id: device.id,
                            host: device.host,
                            port: device.zxtouch_port.unwrap_or(6000),
                            password,
                            email,
                            run_id: id,
                            resume,
                            following,
                            batch_emails,
                        },
                        reservation,
                    );
                    loop {
                        if cancel.load(Ordering::Acquire) {
                            execution.stop.store(true, Ordering::Release);
                        }
                        match execution.events.recv_timeout(Duration::from_millis(100)) {
                            Ok(event) => {
                                let exited = event["type"] == "exited";
                                let _ = tx.send(event);
                                if exited {
                                    break;
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(_) => {
                                let _=tx.send(serde_json::json!({"type":"error","message":"注册进程通道已关闭"}));
                                let _ = tx.send(serde_json::json!({"type":"exited"}));
                                break;
                            }
                        }
                    }
                }
                Err(error) => {
                    drop(reservation);
                    let _ = tx.send(serde_json::json!({"type":"error","message":error}));
                    let _ = tx.send(serde_json::json!({"type":"exited"}));
                }
            }
        });
        self.registration.execution = Some(rv_registration::runner::Execution { stop, events: rx });
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        let mut messages = Vec::new();
                        if let Some(execution) = &this.registration.execution {
                            while let Ok(value) = execution.events.try_recv() {
                                messages.push(value);
                            }
                        }
                        for event in messages {
                            match event["type"].as_str() {
                                Some("progress" | "account_result" | "result") => {
                                    let value = event["value"].clone();
                                    if let Some(run_id) = event["run_id"].as_str() {
                                        if this.registration.active_run.as_deref() != Some(run_id) {
                                            this.registration.events.clear();
                                        }
                                        this.registration.active_run = Some(run_id.to_owned());
                                        if let Some(email_id) =
                                            this.registration.execution_jobs.get(run_id).cloned()
                                        {
                                            this.registration.selected_email = Some(email_id);
                                        }
                                    }
                                    if event["type"] == "account_result"
                                        && matches!(
                                            value["status"].as_str(),
                                            Some("completed" | "discarded")
                                        )
                                    {
                                        if let Some(email) =
                                            this.registration.selected_email.clone()
                                        {
                                            if this.registration.batch_pending.contains(&email) {
                                                this.registration
                                                    .batch_pending
                                                    .retain(|id| id != &email);
                                                this.registration.batch_finished += 1;
                                            }
                                        }
                                    }
                                    if let Some(message) = value["host_error"].as_str() {
                                        this.registration.error = Some(message.into());
                                    }
                                    let run_id =
                                        this.registration.active_run.clone().unwrap_or_default();
                                    if let Some(run) =
                                        this.registration.runs.iter_mut().find(|r| r.id == run_id)
                                    {
                                        run.projection = value.clone();
                                        run.has_checkpoint = !matches!(
                                            value["status"].as_str(),
                                            Some("completed" | "discarded")
                                        );
                                    } else if let Some(email_id) = &this.registration.selected_email
                                    {
                                        this.registration.runs.push(Run {
                                            id: run_id,
                                            device_id: selected_id.to_string(),
                                            email_id: email_id.clone(),
                                            proxy_id: this
                                                .registration
                                                .environment
                                                .proxy_id
                                                .clone(),
                                            projection: value.clone(),
                                            has_checkpoint: true,
                                            batch: None,
                                        });
                                    }
                                    this.registration.events.push(value);
                                    if this.registration.events.len() > 200 {
                                        this.registration.events.remove(0);
                                    }
                                }
                                Some("error") => {
                                    this.registration.error =
                                        event["message"].as_str().map(Into::into)
                                }
                                Some("exited") => {
                                    this.registration.execution = None;
                                    this.registration.active_device = None;
                                    this.registration.stopping = false;
                                    this.registration.loading = true;
                                    let paths = this.book.paths().clone();
                                    cx.spawn(async move |this, cx| {
                                        let result = cx
                                            .background_executor()
                                            .spawn(async move { paths.registration_runs() })
                                            .await;
                                        let _ = this.update(cx, |this, cx| {
                                            this.registration.loading = false;
                                            match result {
                                                Ok(runs) => this.registration.runs = runs,
                                                Err(error) => {
                                                    this.registration.error =
                                                        Some(error.to_string())
                                                }
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                }
                                _ => {}
                            }
                        }
                        cx.notify();
                        this.registration.execution.is_some()
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
}
