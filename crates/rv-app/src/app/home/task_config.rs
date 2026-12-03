//! Per-shop task configuration. Execution and results stay in the backend/tasks list.
use super::*;
use crate::assets::FunctionIcon;
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable, Icon, IconName, Selectable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    form::{Field, Form},
    h_flex,
    input::{Input, InputState},
    tooltip::Tooltip,
    v_flex,
};

pub(in crate::app) struct TaskConfigView {
    pub rows: Vec<AppTask>,
    pub sequence: u64,
    pub editing: Option<String>,
    pub cron: Entity<InputState>,
    pub running: std::collections::HashSet<String>,
}

#[cfg(test)]
mod tests {
    use rv_core::workspace::WorkspaceStore;
    #[gpui::test]
    fn keepalive_presets_fit_and_save_only_the_selected_shop_without_starting(
        cx: &mut gpui::TestAppContext,
    ) {
        let device = rv_core::Connection::new("fixture", "example.invalid", 5900);
        let (app, cx, _dir) = crate::app::ui_tests::setup(cx, vec![device.clone()]);
        cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(720.)));
        let ids = cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.home.task_worker.take();
                let ids = crate::app::chat::test_support::seed(app.book.paths(), device.id);
                app.open_app_detail(ids[0].clone(), window, cx);
                app.home.business.show_tasks = true;
                app.reload_shop_tasks(cx);
                ids
            })
        });
        cx.run_until_parked();
        for width in [1000., 800.] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(720.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            for text in ["1h", "1d", "7d", "14d", "20d"] {
                let selector = Box::leak(format!("shop-task-preset-{text}").into_boxed_str());
                let bounds = cx.debug_bounds(selector).expect("preset must be visible");
                let body = cx.debug_bounds("shop-data-body").unwrap();
                assert!(
                    bounds.left() >= body.left() && bounds.right() <= body.right(),
                    "{text} must fit at {width}"
                );
            }
        }
        crate::app::ui_tests::click(cx, "shop-task-preset-7d");
        app.read_with(cx, |app, _| {
            let store = WorkspaceStore::open(app.book.paths()).unwrap();
            let tasks = store.configured_tasks(&ids[0]).unwrap();
            let keepalive = tasks.iter().find(|task| task.kind == "refresh").unwrap();
            assert_eq!(keepalive.cron_expression, "@every 7d");
            assert!(
                tasks
                    .iter()
                    .all(|task| !task.enabled && task.next_run_at.is_none())
            );
            assert!(
                store
                    .configured_tasks(&ids[1])
                    .unwrap()
                    .iter()
                    .all(|task| !task.cron_expression.starts_with("@every"))
            );
        });
        crate::app::ui_tests::click(cx, "shop-task-preset-14d");
        app.read_with(cx, |app, _| {
            assert_eq!(
                app.home
                    .task_config
                    .rows
                    .iter()
                    .find(|task| task.kind == "refresh")
                    .unwrap()
                    .cron_expression,
                "@every 14d"
            );
        });
        crate::app::ui_tests::click(cx, "shop-task-preset-20d");
        app.read_with(cx, |app, _| {
            let task = app
                .home
                .task_config
                .rows
                .iter()
                .find(|task| task.kind == "refresh")
                .unwrap();
            assert_eq!(task.cron_expression, "@every 20d");
            assert!(!task.enabled && task.next_run_at.is_none());
        });
    }
}
impl TaskConfigView {
    pub fn new(window: &mut Window, cx: &mut Context<AddressBookApp>) -> Self {
        Self {
            rows: vec![],
            sequence: 0,
            editing: None,
            cron: cx.new(|cx| {
                InputState::new(window, cx).placeholder("秒 分 时 日 月 星期 [年] / @every 7d")
            }),
            running: Default::default(),
        }
    }
}
fn label(kind: &str) -> &'static str {
    match kind {
        "session" => "基础资料",
        "refresh" => "会话保持",
        "products" => "商品同步",
        "orders" => "订单同步",
        "chat_inbox" => "消息同步",
        "chat_threads" => "消息同步",
        "chat_send" => "消息发送",
        "notification_stats" => "未读统计",
        "notifications" => "通知同步",
        _ => "任务",
    }
}
const KEEPALIVE_PRESETS: [(&str, &str); 5] = [
    ("1h", "@every 1h"),
    ("1d", "@every 1d"),
    ("7d", "@every 7d"),
    ("14d", "@every 14d"),
    ("20d", "@every 20d"),
];
impl AddressBookApp {
    pub(in crate::app) fn task_error_message(
        &self,
        operation: &'static str,
        task_id: Option<&str>,
        error: &rv_core::StoreError,
    ) -> String {
        let app_id = self.home.editing.as_ref().map(|app| app.id.as_str());
        tracing::error!(operation,task_id,app_id,error=%error,"Task operation failed");
        match error {
            rv_core::StoreError::Invalid(message) => message.clone(),
            rv_core::StoreError::Conflict => "任务已变化，请重试".into(),
            _ => format!("{operation}失败，请查看日志"),
        }
    }

    pub(super) fn reload_shop_tasks(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.home.editing.as_ref().map(|a| a.id.clone()) else {
            return;
        };
        self.home.task_config.sequence += 1;
        let sequence = self.home.task_config.sequence;
        let paths = self.book.paths().clone();
        cx.spawn(async move |this, cx| {
            let query_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    WorkspaceStore::open(&paths).and_then(|s| s.configured_tasks(&query_id))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.home.task_config.sequence != sequence
                    || this.home.editing.as_ref().is_none_or(|app| app.id != id)
                {
                    return;
                }
                match result {
                    Ok(mut rows) => {
                        rows.sort_by_key(|task| match task.kind.as_str() {
                            "refresh" => 0,
                            "session" => 1,
                            "products" => 2,
                            "orders" => 3,
                            "chat_threads" => 4,
                            "notification_stats" => 5,
                            _ => 6,
                        });
                        this.home.task_config.rows = rows;
                    }
                    Err(e) => {
                        this.set_error_status(this.task_error_message("读取任务配置", None, &e), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn edit_shop_task(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.home.task_config.rows.iter().find(|t| t.id == id) else {
            return;
        };
        let value = task.cron_expression.clone();
        self.home.task_config.editing = Some(id.to_owned());
        self.home.task_config.cron.update(cx, |s, cx| {
            s.set_value(value, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }
    fn save_shop_task(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let cron = self.home.task_config.cron.read(cx).value().to_string();
        self.save_shop_task_schedule(id, cron, cx);
    }
    fn save_shop_task_schedule(&mut self, id: &str, cron: String, cx: &mut Context<Self>) {
        if self.read_only || self.home.task_config.running.contains(id) {
            return;
        }
        let Some(app_id) = self.home.editing.as_ref().map(|app| app.id.clone()) else {
            return;
        };
        let id = id.to_owned();
        let paths = self.book.paths().clone();
        self.home.task_config.running.insert(id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let query_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    WorkspaceStore::open(&paths).and_then(|mut store| {
                        if store.task(&query_id)?.app_id != app_id.as_str() {
                            return Err(rv_core::StoreError::Conflict);
                        }
                        store.reschedule_task(&query_id, &cron)
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home.task_config.running.remove(&id);
                match result {
                    Ok(task) => {
                        if this
                            .home
                            .editing
                            .as_ref()
                            .is_some_and(|app| app.id.as_str() == task.app_id)
                        {
                            if this.home.task_config.editing.as_deref() == Some(&id) {
                                this.home.task_config.editing = None;
                            }
                            this.reload_shop_tasks(cx);
                        }
                    }
                    Err(error) => this.set_error_status(
                        this.task_error_message("保存任务计划", Some(&id), &error),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn toggle_shop_task(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        match rv_business::tasks::set_task_enabled(self.book.paths(), id, enabled) {
            Ok(task) => self.set_status(
                format!(
                    "{}{}",
                    label(&task.kind),
                    if enabled {
                        "已提交，等待执行"
                    } else {
                        "已停止"
                    }
                ),
                cx,
            ),
            Err(e) => {
                self.set_error_status(self.task_error_message("设置任务启停", Some(id), &e), cx)
            }
        }
        self.reload_shop_tasks(cx);
    }
    fn execute_shop_task_now(&mut self, task: AppTask, cx: &mut Context<Self>) {
        if self.read_only
            || task.status == "running"
            || self.home.task_config.running.contains(&task.id)
        {
            return;
        }
        let id = match AppId::from_idfv(&task.app_id) {
            Ok(id) => id,
            Err(error) => {
                self.set_error_status(error.to_string(), cx);
                return;
            }
        };
        let paths = self.book.paths().clone();
        let name = label(&task.kind);
        self.home.task_config.running.insert(task.id.clone());
        cx.notify();
        cx.spawn(async move|this,cx| {
            let result=rv_business::shop_sync::execute_now(paths,id.clone(),task.kind).await;
            let _=this.update(cx,|this,cx| {
                this.home.task_config.running.remove(&task.id);
                match result {
                    Ok(())=>this.set_status(format!("{name}已执行"),cx),
                    Err(error)=>{
                        tracing::error!(app_id=%id.as_str(),task_id=%task.id,%error,"Immediate shop operation failed");
                        this.set_error_status(error,cx);
                    },
                }
                this.reload_shop_tasks(cx);
                if this.home.editing.as_ref().is_some_and(|app|app.id==id) {this.reload_business_data(cx);}
                cx.notify();
            });
        }).detach();
    }
    pub(super) fn open_task_execution_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        self.settings.page = Some(crate::app::settings::SettingsPage::Tasks);
        self.settings.revision = self.settings.revision.wrapping_add(1);
        self.load_task_list(cx);
        cx.notify();
    }
    pub(in crate::app) fn render_shop_task_config(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.home.task_config;
        let phone_refresh = self
            .home
            .editing
            .as_ref()
            .and_then(|app| self.home.card_context.get(&app.id))
            .is_some_and(|context| matches!(context.token_source, TokenSource::Phone(_)));
        let mut form = Form::horizontal().small();
        for task in &view.rows {
            let id = task.id.clone();
            let editing = view.editing.as_deref() == Some(id.as_str());
            let mut controls = h_flex().gap_2().items_center().min_w_0();
            if editing {
                controls = controls
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&view.cron).small().disabled(self.read_only)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("shop-task-save-{id}")))
                            .small()
                            .primary()
                            .icon(IconName::Check)
                            .tooltip("保存计划")
                            .accessibility_label("保存计划")
                            .disabled(self.read_only)
                            .on_click({
                                let id = id.clone();
                                cx.listener(move |this, _, _, cx| this.save_shop_task(&id, cx))
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("shop-task-cancel-{id}")))
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .tooltip("取消编辑")
                            .accessibility_label("取消编辑")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.home.task_config.editing = None;
                                cx.notify();
                            })),
                    );
            } else {
                controls = controls
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_normal()
                            .text_color(crate::theme::muted(cx))
                            .truncate()
                            .child(
                                KEEPALIVE_PRESETS
                                    .iter()
                                    .find(|(_, expression)| *expression == task.cron_expression)
                                    .map(|(text, _)| format!("每{text}"))
                                    .unwrap_or_else(|| task.cron_expression.clone()),
                            ),
                    )
                    .when(task.kind == "refresh", |row| {
                        row.child(h_flex().gap_1().flex_shrink_0().children(
                            KEEPALIVE_PRESETS.into_iter().map(|(text, expression)| {
                                Button::new(SharedString::from(format!(
                                    "shop-task-preset-{id}-{text}"
                                )))
                                .xsmall()
                                .ghost()
                                .label(text)
                                .selected(task.cron_expression == expression)
                                .disabled(self.read_only || view.running.contains(&id))
                                .tooltip(format!("每{text}执行一次，保留当前启停状态"))
                                .debug_selector(move || format!("shop-task-preset-{text}"))
                                .on_click({
                                    let id = id.clone();
                                    cx.listener(move |this, _, _, cx| {
                                        this.save_shop_task_schedule(&id, expression.into(), cx);
                                    })
                                })
                            }),
                        ))
                    })
                    .child(
                        Button::new(SharedString::from(format!("shop-task-edit-{id}")))
                            .small()
                            .ghost()
                            .icon(IconName::Settings2)
                            .tooltip("修改执行计划")
                            .accessibility_label("修改计划")
                            .disabled(self.read_only)
                            .on_click({
                                let id = id.clone();
                                cx.listener(move |this, _, window, cx| {
                                    this.edit_shop_task(&id, window, cx)
                                })
                            }),
                    );
            }
            let next = task
                .next_run_at
                .and_then(|time| chrono::DateTime::from_timestamp(time, 0))
                .map(|time| {
                    time.with_timezone(&chrono::Local)
                        .format("%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|| "—".into());
            let detail = if task.error_code.as_deref() == Some("access_token") && task.enabled {
                "等待 Token".to_string()
            } else if task.kind == "refresh" && phone_refresh {
                "手机负责刷新".into()
            } else if task.status == "running" {
                "执行中".into()
            } else if task.next_run_at.is_some() {
                format!("下次执行：{next}")
            } else {
                "未安排下次执行".into()
            };
            controls = controls.child(
                h_flex()
                    .id(SharedString::from(format!("shop-task-next-{id}")))
                    .w_32()
                    .flex_shrink_0()
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(crate::theme::muted(cx))
                    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
                    .child(Icon::new(FunctionIcon::Recent).small())
                    .child(next),
            );
            let active = task.enabled
                && (task.next_run_at.is_some()
                    || task.status == "running"
                    || (task.kind == "refresh" && task.status == "unknown"));
            let busy = view.running.contains(&task.id);
            controls = controls.child(
                Button::new(SharedString::from(format!("shop-task-now-{id}")))
                    .small()
                    .ghost()
                    .icon(FunctionIcon::Refresh)
                    .loading_icon(IconName::LoaderCircle)
                    .tooltip("立即执行一次，不改变定时计划")
                    .accessibility_label("立即执行")
                    .debug_selector({
                        let id = id.clone();
                        move || format!("shop-task-now-{id}")
                    })
                    .loading(busy)
                    .disabled(
                        self.read_only
                            || task.status == "running"
                            || (task.kind == "refresh" && phone_refresh),
                    )
                    .on_click({
                        let task = task.clone();
                        cx.listener(move |this, _, _, cx| {
                            this.execute_shop_task_now(task.clone(), cx)
                        })
                    }),
            );
            controls = controls.child(
                Button::new(SharedString::from(format!("shop-task-toggle-{id}")))
                    .small()
                    .ghost()
                    .icon(if active {
                        Icon::new(IconName::Pause)
                    } else {
                        Icon::new(FunctionIcon::Play)
                    })
                    .accessibility_label(if active {
                        "停止定时调度"
                    } else {
                        "启动定时调度"
                    })
                    .disabled(self.read_only || (task.kind == "refresh" && phone_refresh) || busy)
                    .tooltip(if task.kind == "refresh" && phone_refresh {
                        "Token 来源为手机，由手机 App 刷新"
                    } else if active {
                        "停止任务"
                    } else {
                        "启动定时调度"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_shop_task(&id, !active, cx);
                    })),
            );
            form = form.child(
                Field::new()
                    .label_fn({
                        let name = label(&task.kind);
                        let icon = match task.kind.as_str() {
                            "products" => FunctionIcon::Products,
                            "orders" => FunctionIcon::Orders,
                            "chat_inbox" | "chat_threads" | "chat_send" => FunctionIcon::Chat,
                            "notification_stats" | "notifications" => FunctionIcon::Mail,
                            "refresh" => FunctionIcon::Shield,
                            _ => FunctionIcon::User,
                        };
                        move |_, cx| {
                            h_flex()
                                .gap_2()
                                .items_center()
                                .font_normal()
                                .child(Icon::new(icon.clone()))
                                .child(crate::typography::label(name, cx))
                        }
                    })
                    .items_center()
                    .child(controls),
            );
        }
        v_flex()
            .id("shop-task-config")
            .debug_selector(|| "shop-task-config".into())
            .gap_2()
            .when(view.rows.is_empty(), |v| v.child(crate::ui::empty_icon(cx)))
            .child(form)
            .into_any_element()
    }
}
