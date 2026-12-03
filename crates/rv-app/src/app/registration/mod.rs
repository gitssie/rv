//! Native projection of the Python engine. No registration routing lives here.
mod batches;
mod diagram;
mod import_dialog;
mod projection;
mod settings;
mod view;
mod window;
use super::{AddressBookApp, Modal};
use gpui::*;
use gpui_component::input::{InputEvent, InputState};
use import_dialog::ImportDraft;
use rv_core::registration::{Email, EmailBatch, Environment, Run};
use serde_json::Value;
use std::{sync::atomic::Ordering, time::Duration};

pub(in crate::app) const BUNDLE_ID: &str = "lt.manodrabuziai.fr";

pub(super) struct RegistrationState {
    pub change_ip_url: Entity<InputState>,
    pub change_ip_busy: bool,
    change_url_initialized: bool,
    change_url_revision: u64,
    change_url_save_task: Option<Task<()>>,
    pub open: bool,
    pub window: Option<WindowHandle<gpui_component::Root>>,
    main_window: Option<WindowHandle<gpui_component::Root>>,
    pub window_opening: bool,
    pub window_environment: bool,
    pub component_dialog: Option<u8>,
    input_window: WindowId,
    input_subscription: Option<Subscription>,
    pub loading: bool,
    pub import_draft: Option<ImportDraft>,
    pub import_rules: rv_core::registration::CredentialRules,
    pub import_saving: bool,
    pub import_batch_name: Entity<InputState>,
    pub import_batches: Vec<EmailBatch>,
    pub selected_import_batch: Option<String>,
    pub visible_email_indices: Vec<usize>,
    pub environment_busy: bool,
    pub environment_operation: Option<rv_registration::environment::Operation>,
    pub environment_progress: Option<rv_registration::environment::Progress>,
    pub uv_version: Option<String>,
    pub uv_available: bool,
    pub environment: Environment,
    pub environment_revision: String,
    pub graph: Option<Value>,
    pub emails: Vec<Email>,
    pub runs: Vec<Run>,
    pub selected_email: Option<String>,
    pub events: Vec<Value>,
    pub expanded: Option<String>,
    pub selected_node: Option<String>,
    pub resume_node: Option<(String, String)>,
    pub error: Option<String>,
    pub environment_message: Option<String>,
    pub execution: Option<rv_registration::runner::Execution>,
    pub active_run: Option<String>,
    pub active_device: Option<rv_core::ConnectionId>,
    pub batch_pending: Vec<String>,
    pub batch_emails: Vec<String>,
    pub batch_device: Option<rv_core::ConnectionId>,
    pub batch_import_id: Option<String>,
    pub batch_total: usize,
    pub batch_finished: usize,
    pub execution_jobs: std::collections::HashMap<String, String>,
    pub sequence: u64,
    pub stopping: bool,
    pub emails_scroll: UniformListScrollHandle,
    pub events_scroll: UniformListScrollHandle,
}
impl RegistrationState {
    pub fn new(window: &mut Window, cx: &mut Context<AddressBookApp>) -> Self {
        let change_ip_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("换 IP URL（必填）"));
        Self {
            change_ip_url,
            change_ip_busy: false,
            change_url_initialized: false,
            change_url_revision: 0,
            change_url_save_task: None,
            open: false,
            window: None,
            main_window: window.window_handle().downcast::<gpui_component::Root>(),
            window_opening: false,
            window_environment: false,
            component_dialog: None,
            input_window: window.window_handle().window_id(),
            input_subscription: None,
            loading: false,
            import_draft: None,
            import_rules: Default::default(),
            import_saving: false,
            import_batch_name: cx
                .new(|cx| InputState::new(window, cx).placeholder("留空按日期时间命名")),
            import_batches: vec![],
            selected_import_batch: None,
            visible_email_indices: vec![],
            environment_busy: false,
            environment_operation: None,
            environment_progress: None,
            uv_version: None,
            uv_available: false,
            environment: Default::default(),
            environment_revision: String::new(),
            graph: None,
            emails: vec![],
            runs: vec![],
            selected_email: None,
            events: vec![],
            expanded: None,
            selected_node: None,
            resume_node: None,
            error: None,
            environment_message: None,
            execution: None,
            active_run: None,
            active_device: None,
            batch_pending: vec![],
            batch_emails: vec![],
            batch_device: None,
            batch_import_id: None,
            batch_total: 0,
            batch_finished: 0,
            execution_jobs: Default::default(),
            sequence: 0,
            stopping: false,
            emails_scroll: UniformListScrollHandle::default(),
            events_scroll: UniformListScrollHandle::default(),
        }
    }
    pub fn selected_run(&self) -> Option<&Run> {
        self.runs
            .iter()
            .rev()
            .find(|r| Some(&r.email_id) == self.selected_email.as_ref())
    }
    pub fn batch_candidates(&self, device: rv_core::ConnectionId) -> Vec<Email> {
        if self.batch_device == Some(device)
            && self.batch_import_id == self.selected_import_batch
            && !self.batch_pending.is_empty()
        {
            self.batch_pending
                .iter()
                .filter_map(|id| {
                    self.visible_emails()
                        .find(|email| &email.id == id && self.email_unused(email))
                })
                .cloned()
                .collect()
        } else {
            self.visible_emails()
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
        if self.registration.window.is_some() || self.registration.window_opening {
            self.open_registration_window(window, cx);
            return;
        }
        self.bind_registration_inputs(window, cx);
        self.close_modal(cx);
        self.registration.open = !self.registration.open;
        if self.registration.open {
            self.settings.page = None;
            if self.selected.is_none() {
                self.selected = self.book.connections().first().map(|d| d.id);
            }
            if self.registration.execution.is_none() {
                self.load_registration(window, cx);
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }
    pub(super) fn subscribe_registration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.registration.input_subscription = Some(cx.subscribe_in(
            &self.registration.change_ip_url,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if !matches!(event, InputEvent::Change) || this.read_only {
                    return;
                }
                this.registration.change_url_initialized = true;
                this.registration.change_url_revision += 1;
                if this.registration.change_url_save_task.is_some() {
                    return;
                }
                this.registration.change_url_save_task = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(400))
                            .await;
                        let Ok((paths, value, revision)) = this.update(cx, |this, cx| {
                            (
                                this.book.paths().clone(),
                                this.registration
                                    .change_ip_url
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_owned(),
                                this.registration.change_url_revision,
                            )
                        }) else {
                            break;
                        };
                        let result = cx
                            .background_executor()
                            .spawn(async move {
                                paths.initialize_registration()?;
                                paths.save_registration_change_url(&value)
                            })
                            .await;
                        let keep = this
                            .update(cx, |this, cx| {
                                if result.is_err() {
                                    this.set_error_status("换 IP URL 保存失败", cx);
                                }
                                if this.registration.change_url_revision == revision {
                                    this.registration.change_url_save_task = None;
                                    false
                                } else {
                                    true
                                }
                            })
                            .unwrap_or(false);
                        if !keep {
                            break;
                        }
                    }
                }));
            },
        ));
    }
    pub(super) fn load_registration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.registration.loading || self.registration.environment_busy {
            return;
        }
        if !self.home.icons.contains_key(BUNDLE_ID) {
            if let Some(control) = self.selected.and_then(|id| self.home.controls.get(&id)) {
                let mut bundles = self
                    .home
                    .apps
                    .iter()
                    .map(|app| app.bundle_id.clone())
                    .collect::<Vec<_>>();
                if !bundles.iter().any(|bundle| bundle == BUNDLE_ID) {
                    bundles.push(BUNDLE_ID.into());
                }
                control
                    .view
                    .update(cx, |view, cx| view.request_home_app_icons(bundles, cx));
            }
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
                    let icon = crate::app_icons::load(&paths, BUNDLE_ID);
                    let change_url = paths.registration_change_url().map_err(|e| e.to_string())?;
                    let emails = paths.registration_emails().map_err(|e| e.to_string())?;
                    let import_batches = paths
                        .registration_email_batches()
                        .map_err(|e| e.to_string())?;
                    let runs = paths.registration_runs().map_err(|e| e.to_string())?;
                    let (uv_available, uv_status) =
                        match rv_registration::environment::detect_uv_version(&paths, &env) {
                            Ok(version) => (true, format!("已检测到 {version}")),
                            Err(_) => (false, "未检测到可用的 uv，请点击安装并初始化环境".into()),
                        };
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
                                                    && rv_core::registration::is_settled(
                                                        &r.projection,
                                                    )
                                            })
                                        })
                                }))
                    });
                    let batch = pending
                        .map(|run| (run.email_id.clone(), run.batch.clone().unwrap_or_default()));
                    Ok::<_, String>((
                        env,
                        emails,
                        runs,
                        graph,
                        batch,
                        uv_available,
                        uv_status,
                        change_url,
                        icon,
                        import_batches,
                    ))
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
                    Ok((
                        env,
                        emails,
                        runs,
                        graph,
                        batch,
                        uv_available,
                        uv_status,
                        change_url,
                        icon,
                        import_batches,
                    )) => {
                        if let Some(icon) = icon {
                            this.home.icons.entry(BUNDLE_ID.into()).or_insert(icon);
                        }
                        if !state.change_url_initialized {
                            state.change_url_initialized = true;
                            state
                                .change_ip_url
                                .update(cx, |input, cx| input.set_value(change_url, window, cx));
                        }
                        state.environment_revision = env.runtime_id.clone();
                        state.environment = env;
                        state.uv_version = Some(uv_status);
                        state.uv_available = uv_available;
                        state.emails = emails;
                        state.import_batches = import_batches;
                        state.runs = runs;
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
                                state.batch_import_id = None;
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
                                                    && rv_core::registration::is_settled(
                                                        &r.projection,
                                                    )
                                            })
                                        })
                                        .cloned()
                                        .collect();
                                    state.batch_total = state.batch_emails.len();
                                    state.batch_finished =
                                        state.batch_total - state.batch_pending.len();
                                    state.batch_device = selected_device;
                                    state.batch_import_id =
                                        batch["import_batch_id"].as_str().map(str::to_owned);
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
                this.sync_registration_import_batches();
                this.load_registration_events(cx);
                if !device_matches && (this.registration.open || this.registration.window.is_some())
                {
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
        self.registration.events_scroll = UniformListScrollHandle::default();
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
    fn import_registration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.registration.execution.is_some() || self.registration.loading || self.read_only {
            return;
        }
        self.registration
            .import_batch_name
            .update(cx, |input, cx| input.set_value("", window, cx));
        let source_window = self.registration.input_window;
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
                        cx.spawn(async move |this, cx| {
                            let result = cx
                                .background_executor()
                                .spawn(async move {
                                    use std::io::Read;
                                    let file = std::fs::File::open(&path)
                                        .map_err(|_| "无法读取邮箱文件")?;
                                    let mut text = String::new();
                                    file.take(2 * 1024 * 1024 + 1)
                                        .read_to_string(&mut text)
                                        .map_err(|_| "邮箱文件必须为 UTF-8 文本")?;
                                    let emails = rv_registration::import::emails(&text)?;
                                    Ok::<_, String>(ImportDraft {
                                        source: path,
                                        rows: emails,
                                    })
                                })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                if this.registration.input_window != source_window {
                                    return;
                                }
                                this.registration.loading = false;
                                if !this.registration.open && this.registration.window.is_none() {
                                    return;
                                }
                                match result {
                                    Ok(draft) => {
                                        if this.read_only
                                            || this.registration.execution.is_some()
                                            || !matches!(this.modal, Modal::None)
                                        {
                                            this.set_error_status("请关闭当前窗口后重新导入", cx);
                                        } else {
                                            this.registration.import_draft = Some(draft);
                                            this.registration.error = None;
                                            this.modal = Modal::RegistrationImport;
                                        }
                                    }
                                    Err(e) => this.set_error_status(e, cx),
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
    fn confirm_abandon_registration(
        &mut self,
        id: String,
        device: rv_core::ConnectionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_component::WindowExt;
        if self.read_only || self.registration.execution.is_some() || self.registration.loading {
            return;
        }
        let owner = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let owner = owner.clone(); let id = id.clone();
            alert.title("放弃原注册记录")
                .description("保留原邮箱及检查点历史，结束此注册任务。此操作只结束本地记录，不清理手机，也不表示注册成功。")
                .confirm()
                .button_props(gpui_component::dialog::DialogButtonProps::default().show_cancel(true).ok_text("放弃记录").cancel_text("取消"))
                .on_ok(move |_, _, cx| {
                    owner.update(cx, |this, cx| this.abandon_registration(id.clone(), device, cx));
                    true
                })
        });
    }
    fn abandon_registration(
        &mut self,
        id: String,
        device: rv_core::ConnectionId,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.registration.execution.is_some() || self.registration.loading {
            return;
        }
        self.registration.loading = true;
        let paths = self.book.paths().clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    rv_registration::runner::abandon(&paths, device, &id)?;
                    paths
                        .registration_runs()
                        .map_err(|_| "无法刷新执行记录".to_owned())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.registration.loading = false;
                match result {
                    Ok(runs) => {
                        this.registration.runs = runs;
                        this.registration.resume_node = None;
                        if this.registration.batch_device == Some(device) {
                            this.registration.batch_pending.clear();
                            this.registration.batch_emails.clear();
                            this.registration.batch_total = 0;
                            this.registration.batch_finished = 0;
                            this.registration.batch_device = None;
                            this.registration.batch_import_id = None;
                        }
                        this.set_status("原记录已放弃，可选择新邮箱开始", cx);
                    }
                    Err(error) => this.set_error_status(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn request_registration_ip_change(&mut self, cx: &mut Context<Self>) {
        if self.read_only
            || self.registration.change_ip_busy
            || self.registration.execution.is_some()
            || self.registration.loading
            || self.registration.environment_busy
        {
            return;
        }
        let url = match rv_registration::runner::validate_change_url(
            self.registration.change_ip_url.read(cx).value().as_ref(),
        ) {
            Ok(url) => url,
            Err(error) => {
                self.set_error_status(error, cx);
                return;
            }
        };
        self.registration.change_ip_busy = true;
        cx.spawn(async move |this, cx| {
            let result = rv_business::proxy::request_change_url(url).await;
            let _ = this.update(cx, |this, cx| {
                this.registration.change_ip_busy = false;
                match result {
                    Ok(status) => {
                        this.set_status(format!("换 IP 请求已返回成功（HTTP {status}）"), cx)
                    }
                    Err(error) => this.set_error_status(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn start_registration(&mut self, resume: bool, cx: &mut Context<Self>) {
        self.start_registration_with(resume, false, cx);
    }
    fn start_registration_with(&mut self, resume: bool, batch: bool, cx: &mut Context<Self>) {
        self.start_registration_from(resume, batch, None, cx);
    }
    fn start_registration_from(
        &mut self,
        resume: bool,
        batch: bool,
        start_at: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.read_only
            || self.registration.execution.is_some()
            || self.registration.loading
            || self.registration.environment_busy
            || self.registration.change_ip_busy
        {
            return;
        }
        let change_url = match rv_registration::runner::validate_change_url(
            self.registration.change_ip_url.read(cx).value().as_ref(),
        ) {
            Ok(value) => value,
            Err(error) => {
                self.set_error_status(error, cx);
                return;
            }
        };
        let result = (|| {
            if self.registration.graph.is_none() {
                return Err("请先在注册环境设置中初始化并校验环境".to_owned());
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
                && self.registration.batch_import_id == self.registration.selected_import_batch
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
        let resume_at = self
            .registration
            .resume_node
            .as_ref()
            .filter(|(run, _)| resume && run == &id)
            .map(|(_, node)| node.clone());
        self.registration.resume_node = None;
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
                || self.registration.batch_import_id != self.registration.selected_import_batch
                || self.registration.batch_pending.is_empty())
        {
            self.registration.batch_pending = std::iter::once(email.id.clone())
                .chain(following.iter().map(|job| job.email.id.clone()))
                .collect();
            self.registration.batch_emails = self.registration.batch_pending.clone();
            self.registration.batch_total = self.registration.batch_pending.len();
            self.registration.batch_finished = 0;
            self.registration.batch_device = Some(device.id);
            self.registration.batch_import_id = self.registration.selected_import_batch.clone();
        } else if (!resume && !batch)
            || self.registration.batch_device != Some(device.id)
            || self.registration.batch_import_id != self.registration.selected_import_batch
            || !self.registration.batch_pending.contains(&email.id)
        {
            self.registration.batch_pending.clear();
            self.registration.batch_emails.clear();
            self.registration.batch_total = 0;
            self.registration.batch_finished = 0;
            self.registration.batch_device = None;
            self.registration.batch_import_id = None;
        }
        self.registration.execution_jobs = std::iter::once((id.clone(), email.id.clone()))
            .chain(
                following
                    .iter()
                    .map(|job| (job.run_id.clone(), job.email.id.clone())),
            )
            .collect();
        self.registration.events.clear();
        self.registration.events_scroll = UniformListScrollHandle::default();
        let paths = self.book.paths().clone();
        let env = self.registration.environment.clone();
        self.registration.error = None;
        self.registration.stopping = false;
        self.registration.active_run = Some(id.clone());
        self.registration.active_device = Some(device.id);
        // Phone credentials are read off the UI thread and never placed in the view.
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancel.clone();
        let selected_id = device.id;
        let batch_emails = self.registration.batch_emails.clone();
        let import_batch_id = self.registration.batch_import_id.clone();
        std::thread::spawn(move || {
            let result = paths
                .load_password(device.id)
                .map_err(|_| "无法读取已保存的手机密码".to_owned())
                .map(|password| password.unwrap_or_default());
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
                            resume_at,
                            following,
                            batch_emails,
                            import_batch_id,
                            change_url,
                            start_at,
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
                        if messages.is_empty() {
                            return this.registration.execution.is_some();
                        }
                        for event in messages {
                            match event["type"].as_str() {
                                Some("progress" | "account_result" | "result") => {
                                    let value = event["value"].clone();
                                    if let Some(run_id) = event["run_id"].as_str() {
                                        if this.registration.active_run.as_deref() != Some(run_id) {
                                            this.registration.events.clear();
                                            this.registration.events_scroll =
                                                UniformListScrollHandle::default();
                                        }
                                        this.registration.active_run = Some(run_id.to_owned());
                                        if let Some(email_id) =
                                            this.registration.execution_jobs.get(run_id).cloned()
                                        {
                                            this.registration.selected_email = Some(email_id);
                                        }
                                    }
                                    if event["type"] == "account_result"
                                        && rv_core::registration::is_settled(&value)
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
                                        run.has_checkpoint =
                                            !rv_core::registration::is_settled(&value);
                                    } else if let Some(email_id) = &this.registration.selected_email
                                    {
                                        this.registration.runs.push(Run {
                                            id: run_id,
                                            device_id: selected_id.to_string(),
                                            email_id: email_id.clone(),
                                            proxy_id: String::new(),
                                            projection: value.clone(),
                                            has_checkpoint: !rv_core::registration::is_settled(
                                                &value,
                                            ),
                                            batch: None,
                                        });
                                    }
                                    this.registration.events.push(value);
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
