use super::*;
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable,
    alert::Alert,
    button::{Button, ButtonVariants},
    form::{Field, Form},
    group_box::{GroupBox, GroupBoxVariants},
    h_flex,
    select::Select,
    spinner::Spinner,
    v_flex,
};
impl AddressBookApp {
    pub(in crate::app) fn render_registration_environment(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.registration;
        let busy =
            state.environment_busy || state.loading || state.execution.is_some() || self.read_only;
        v_flex().gap_4()
            .child(GroupBox::new().outline().child(crate::typography::label("Python 注册环境",cx))
                .child(Form::horizontal()
                    .child(Field::new().label("uv").child(h_flex().gap_2().items_center()
                        .child(div().flex_1().child(if state.environment.uv.is_empty(){"自动检测 PATH".into()}else{state.environment.uv.clone()}))
                        .child(Button::new("registration-select-uv").label("选择已有 uv").disabled(busy).on_click(cx.listener(|this,_,_,cx|this.pick_registration_environment(false,cx))))
                        .child(Button::new("registration-install-uv").label("安装 uv").disabled(busy).on_click(cx.listener(|this,_,_,cx|this.prepare_registration_environment(true,cx))))))
                    .child(Field::new().label("注册项目").child(h_flex().gap_2().items_center()
                        .child(div().flex_1().child(rv_registration::environment::project(&state.environment).display().to_string()))
                        .child(Button::new("registration-project").label("选择目录").disabled(busy).on_click(cx.listener(|this,_,_,cx|this.pick_registration_environment(true,cx))))))
                    .child(Field::new().label("手机出口代理").child(Select::new(&state.proxy_select).disabled(busy).accessibility_label("手机使用的代理出口")))
                )
                .child(crate::typography::caption("选择手机实际使用的代理；换 IP 链接在代理设置中维护。注册流程仍由手机确认实际出口。",cx))
                .child(h_flex().gap_2()
                    .child(Button::new("registration-save-environment").label("保存配置").disabled(busy).on_click(cx.listener(|this,_,_,cx|this.save_registration_environment(cx))))
                    .child(Button::new("registration-prepare-environment").primary().label(if state.environment_busy{"正在准备…"}else{"准备并校验环境"}).disabled(busy).on_click(cx.listener(|this,_,_,cx|this.prepare_registration_environment(false,cx))))
                )
            )
            .when_some(state.uv_version.clone(),|el,version|el.child(crate::typography::caption(version,cx)))
            .when_some(state.environment_progress.clone(),|el,progress|el.child(v_flex().gap_2()
                .child(h_flex().gap_2().items_center().when(state.environment_busy,|el|el.child(Spinner::new()))
                    .child(crate::typography::label(progress.stage,cx))
                    .child(crate::typography::caption(format!("{}/{} 阶段 · {} 秒",progress.completed,progress.total,progress.elapsed),cx)))
                .when_some(progress.detail,|el,detail|el.child(crate::typography::caption(detail,cx)))
                .when_some(progress.downloaded_bytes,|el,bytes|el.child(crate::typography::caption(format!("安装程序已接收 {} KiB",bytes/1024),cx)))
                .when(state.environment_operation.is_some(),|el|el.child(Button::new("registration-cancel-environment").label("取消准备").on_click(cx.listener(|this,_,_,cx|{
                    if let Some(operation)=&this.registration.environment_operation{operation.cancel.store(true,Ordering::Release);this.registration.environment_message=Some("正在取消并回收安装进程…".into());cx.notify();}
                }))))))
            .when_some(state.environment_message.clone(),|el,message|el.child(Alert::info("registration-environment-message",message)))
            .when_some(state.error.clone(),|el,error|el.child(Alert::error("registration-environment-error",error)))
            .into_any_element()
    }
    fn save_registration_environment(&mut self, cx: &mut Context<Self>) {
        if self.read_only || self.registration.execution.is_some() {
            return;
        }
        let selected = self
            .registration
            .proxy_select
            .read(cx)
            .selected_value()
            .cloned();
        if let Some(label) = selected {
            if let Some((id, _)) = self
                .registration
                .proxies
                .iter()
                .find(|(id, name)| format!("{name} · {}", &id[..id.len().min(8)]) == label)
            {
                self.registration.environment.proxy_id = id.clone();
            }
        }
        let env = self.registration.environment.clone();
        let expected = self.registration.environment_revision.clone();
        let paths = self.book.paths().clone();
        self.registration.environment_busy = true;
        cx.spawn(async move |this, cx| {
            let result =
                cx.background_executor()
                    .spawn(async move {
                        rv_registration::environment::save_config(&paths, &env, &expected)
                    })
                    .await;
            let _ = this.update(cx, |this, cx| {
                this.registration.environment_busy = false;
                match result {
                    Ok(()) => {
                        this.registration.environment_revision =
                            this.registration.environment.runtime_id.clone();
                        this.registration.environment_message = Some("配置已保存".into());
                        this.registration.error = None;
                    }
                    Err(e) => this.registration.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn pick_registration_environment(&mut self, directory: bool, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some(
                if directory {
                    "选择包含 pyproject.toml 和 uv.lock 的注册目录"
                } else {
                    "选择 uv 可执行文件"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picker.await {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| {
                        if this.registration.execution.is_some()
                            || this.registration.environment_busy
                            || this.read_only
                        {
                            return;
                        }
                        if directory {
                            this.registration.environment.project =
                                path.to_string_lossy().into_owned();
                            this.registration.environment.runtime_id.clear();
                            this.registration.graph = None;
                            this.save_registration_environment(cx);
                        } else {
                            this.run_environment_operation(
                                rv_registration::environment::Action::ValidateUv(path),
                                cx,
                            );
                        }
                    });
                }
            }
        })
        .detach();
    }
    fn prepare_registration_environment(&mut self, install: bool, cx: &mut Context<Self>) {
        self.run_environment_operation(
            rv_registration::environment::Action::Prepare {
                install_uv: install,
            },
            cx,
        );
    }
    fn run_environment_operation(
        &mut self,
        action: rv_registration::environment::Action,
        cx: &mut Context<Self>,
    ) {
        if self.read_only
            || self.registration.loading
            || self.registration.execution.is_some()
            || self.registration.environment_busy
        {
            return;
        }
        let mut env = self.registration.environment.clone();
        if let Some(label) = self.registration.proxy_select.read(cx).selected_value() {
            if let Some((id, _)) = self
                .registration
                .proxies
                .iter()
                .find(|(id, name)| format!("{name} · {}", &id[..id.len().min(8)]) == *label)
            {
                env.proxy_id = id.clone();
            }
        }
        self.registration.environment_busy = true;
        if matches!(
            &action,
            rv_registration::environment::Action::Prepare { .. }
        ) {
            self.registration.graph = None;
        }
        self.registration.environment_progress = None;
        self.registration.environment_message = None;
        self.registration.error = None;
        self.registration.environment_operation = Some(rv_registration::environment::start(
            self.book.paths().clone(),
            env,
            action,
        ));
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let active = this
                    .update(cx, |this, cx| {
                        let mut events = Vec::new();
                        let mut disconnected = false;
                        if let Some(operation) = &this.registration.environment_operation {
                            loop {
                                match operation.events.try_recv() {
                                    Ok(event) => events.push(event),
                                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                                    Err(_) => {
                                        disconnected = true;
                                        break;
                                    }
                                }
                            }
                        }
                        for event in events {
                            match event {
                                rv_registration::environment::Event::Configuration(env) => {
                                    if this.registration.environment.runtime_id != env.runtime_id {
                                        this.registration.graph = None;
                                    }
                                    this.registration.environment_revision = env.runtime_id.clone();
                                    this.registration.environment = env;
                                }
                                rv_registration::environment::Event::Progress(progress) => {
                                    this.registration.environment_progress = Some(progress)
                                }
                                rv_registration::environment::Event::Finished(result) => {
                                    this.registration.environment_operation = None;
                                    this.registration.environment_busy = false;
                                    match result {
                                        Ok(ready) => {
                                            this.registration.environment_revision =
                                                ready.environment.runtime_id.clone();
                                            this.registration.environment = ready.environment;
                                            this.registration.uv_version = Some(ready.uv_version);
                                            if let Some(graph) = ready.graph {
                                                this.registration.graph = Some(graph);
                                                this.registration.environment_message =
                                                    Some("运行环境准备完成".into());
                                            } else {
                                                this.registration.environment_message = Some(
                                                    "uv 已校验并保存，可以准备 Python 环境".into(),
                                                );
                                            }
                                        }
                                        Err(error) => {
                                            this.registration.error = Some(error);
                                            this.registration.environment_message = None;
                                        }
                                    }
                                }
                            }
                        }
                        if disconnected && this.registration.environment_operation.is_some() {
                            this.registration.environment_operation = None;
                            this.registration.environment_busy = false;
                            this.registration.error =
                                Some("环境准备进程异常结束，可重新准备".into());
                        }
                        cx.notify();
                        this.registration.environment_operation.is_some()
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
}
