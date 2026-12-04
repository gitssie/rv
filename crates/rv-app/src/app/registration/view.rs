use super::*;
use crate::{assets::FunctionIcon, theme};
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable, Icon, IconName, Sizable,
    alert::Alert,
    badge::Badge,
    breadcrumb::Breadcrumb,
    button::{Button, ButtonVariants, DropdownButton},
    group_box::{GroupBox, GroupBoxVariants},
    h_flex,
    input::Input,
    list::ListItem,
    menu::PopupMenuItem,
    scroll::ScrollableElement,
    spinner::Spinner,
    tag::Tag,
    v_flex,
};

pub(super) fn label(id: &str) -> String {
    match id {
        "prepare_check" => "检查当前环境",
        "prepare_resetsubmit" => "备份并重置",
        "prepare_resetwait" => "等待重置结果",
        "prepare_resetretry" => "检查重置重试条件",
        "prepare_resetsettle" => "核对重置后环境",
        "prepare_ipstop" => "停止 App",
        "prepare_ipbaseline" => "读取原出口",
        "prepare_ipsubmit" => "请求换 IP",
        "prepare_ipwait" => "等待出口变化",
        "prepare_ipcheck" => "检查出口历史",
        "register_launch" => "启动并识别页面",
        "register_restart" => "重新启动 App",
        "register_welcome" => "识别欢迎页",
        "register_choice" => "打开注册入口",
        "register_form" => "选择邮箱注册",
        "register_username_focus" => "定位用户名",
        "register_username" => "填写用户名",
        "register_username_back" => "处理用户名占用",
        "register_email_focus" => "定位邮箱",
        "register_email" => "填写邮箱",
        "register_email_back" => "返回注册入口",
        "register_password_focus" => "定位密码",
        "register_password" => "填写密码",
        "register_terms" => "接受条款",
        "register_marketing" => "关闭营销订阅",
        "register_submitted" => "提交注册",
        "verify_ready" => "等待邮件",
        "verify_fetch" => "自动获取验证码",
        "verify_codeready" => "验证码已获取",
        "verify_focus" => "定位验证码框",
        "verify_filled" => "填写验证码",
        "verify_submitted" => "提交验证",
        "post_inspect" => "识别后续页面",
        "post_cookies" => "处理 Cookie",
        "post_onboarding" => "关闭引导",
        "post_home" => "打开本人资料",
        "post_profile" => "核对本人资料",
        "backup_check" => "备份前检查",
        "backup_submit" => "提交最终备份",
        "backup_wait" => "核对备份结果",
        "discard_check" => "清理前检查",
        "discard_submit" => "提交环境清理",
        "discard_wait" => "核对清理结果",
        "discard_route" => "判断邮箱复用条件",
        "bridge" => "注册进程",
        "host" => "本地执行服务",
        "idle" | "new" => "开始",
        "preparation" => "环境准备",
        "register" => "注册填写",
        "verify" => "邮箱验证",
        "post" => "注册后处理",
        "backup" => "最终备份",
        "discard" => "异常清理",
        "blocked" => "已阻塞",
        "done" => "完成",
        "discarded" => "已废弃",
        "abandoned" => "已放弃",
        _ => return id.replace('_', " "),
    }
    .into()
}
fn failure_label(value: &Value) -> &'static str {
    match value["error"]["code"].as_str() {
        Some("bridge_failed") if value["error"]["exception_type"] == "CheckpointError" => {
            "执行记录读写或恢复失败"
        }
        Some("bridge_failed") => "注册进程异常退出",
        Some("bridge_interrupted" | "execution_interrupted") => "执行已中断",
        Some("host_interrupted")
            if value["host_error"] == "该节点缺少原引擎所需的操作记录，请选择定位或检查节点" =>
        {
            "所选节点缺少原操作记录"
        }
        Some("host_interrupted") if value["host_error"] == "所选恢复节点不存在" => {
            "所选恢复节点已不可用"
        }
        Some("host_interrupted") => match value["host_error"].as_str() {
            Some("Python 进度管道不是 UTF-8 编码") => "注册进程通信编码错误",
            Some("Python 进度管道断开") => "注册进程通信中断",
            Some("Python 返回非协议消息") => "注册进程返回了无效通信数据",
            Some("Python 进程未返回最终结果，保留原检查点") => "注册进程未返回结果，检查点已保留",
            Some("无法保存最终结果，保留原检查点") => "注册结果保存失败，检查点已保留",
            Some(message) if message.starts_with("无法启动 Python 注册进程") => "无法启动注册进程",
            Some(message) if message.starts_with("Python 进程异常退出") => "注册进程异常退出，检查点已保留",
            _ => "注册执行异常，请查看具体错误",
        },
        Some("email_taken") => "邮箱已注册",
        Some("phone_required") => "要求绑定手机号码",
        Some("failed_registration_discarded") => "注册受阻，已清理环境",
        Some("user_abandoned") => "已手动放弃原记录",
        Some("stage_timeout") if value["error"]["observed_page"] == "unknown" => {
            "页面未识别，确认超时"
        }
        Some("stage_timeout") => "等待页面确认超时",
        Some("read_only_retry_exhausted") => "读取重试次数已耗尽",
        Some("username_input_not_applied") => "用户名未填入输入框",
        Some("email_input_not_applied") => "邮箱未填入输入框",
        Some("code_input_not_applied") => "验证码未填入输入框",
        Some("input_focus_target_unavailable" | "input_not_ready") => "输入框未就绪",
        Some("input_blur_not_confirmed") => "输入框失焦未确认",
        Some("target_not_unique") => "未能唯一定位操作目标",
        Some("verification_code_not_confirmed") => "验证码填写未确认",
        Some("verify_button_obscured" | "submit_button_obscured") => "提交按钮被遮挡",
        Some("app_state_check_failed") => "手机环境核对不一致",
        Some("timeout" | "OperationTimeout" | "AppStateTimeout") => "请求超时",
        Some("network_error" | "network_unavailable" | "device_unreachable") => "手机连接暂不可用",
        _ => "步骤执行失败",
    }
}
fn status(value: &Value) -> &'static str {
    if rv_core::registration::email_already_registered(value) {
        return "邮箱已注册";
    }
    match value["status"].as_str() {
        Some("running") => "运行中",
        Some("blocked") => "已阻塞",
        Some("completed") => "完成",
        Some("discarded") => "已废弃",
        Some("abandoned") => "已放弃",
        _ => "等待开始",
    }
}
impl AddressBookApp {
    pub(in crate::app) fn render_registration(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.registration;
        let current = state.current().cloned().unwrap_or_default();
        let email = state
            .emails
            .iter()
            .find(|e| Some(&e.id) == state.selected_email.as_ref());
        if state.graph.is_none() && !state.loading {
            return v_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(crate::typography::label("注册环境配置", cx))
                .child(crate::typography::caption(
                    "首次使用：点击安装并初始化环境（已有 uv 时准备并校验环境），完成后选择手机并导入邮箱清单。",
                    cx,
                ))
                .child(
                    div()
                        .id("registration-first-setup")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(self.render_registration_environment(cx)),
                )
                .into_any_element();
        }
        let device = self.selected.and_then(|id| self.book.get(id));
        let mailbox_width = px((f32::from(width) * 0.28).clamp(208., 280.));
        let graph_width = (width - mailbox_width - px(44.)).max(px(0.));
        v_flex()
            .id("registration-workspace")
            .w_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .items_stretch()
            .gap_3()
            .child(
                crate::ui::tool_actions()
                    .flex_shrink_0()
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("registration-app-icon")
                                    .child(self.app_avatar(super::BUNDLE_ID).small()),
                            )
                            .child(
                                Breadcrumb::new().child(
                                    device
                                        .map(|d| d.name.clone())
                                        .unwrap_or("请选择手机".into()),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("registration-change-ip-url")
                            .w_80()
                            .max_w_full()
                            .min_w_0()
                            .child(
                                Input::new(&state.change_ip_url)
                                    .prefix(Icon::new(IconName::Network))
                                    .disabled(
                                        state.execution.is_some()
                                            || state.change_ip_busy
                                            || self.read_only,
                                    ),
                            ),
                    )
                    .child(
                        Button::new("registration-change-ip")
                            .ghost()
                            .icon(FunctionIcon::Refresh)
                            .accessibility_label("切换 IP")
                            .loading(state.change_ip_busy)
                            .disabled(
                                state.execution.is_some()
                                    || state.loading
                                    || state.environment_busy
                                    || self.read_only,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_registration_ip_change(cx)
                            })),
                    )
                    .child(div().flex_1())
                    .when(state.window.is_none(), |row| {
                        row.child(
                            Button::new("registration-detach")
                                .ghost()
                                .icon(IconName::ExternalLink)
                                .accessibility_label("在独立窗口中打开注册")
                                .disabled(state.window_opening || state.import_saving || state.loading)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_registration_window(window, cx);
                                })),
                        )
                    })
                    .when(state.window.is_some(), |row| {
                        row.child(
                            Button::new("registration-attach")
                                .ghost()
                                .icon(IconName::PanelLeftClose)
                                .accessibility_label("切回主窗口")
                                .disabled(state.window_opening || state.import_saving || state.loading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.attach_registration_window(cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("registration-environment")
                            .ghost()
                            .icon(IconName::Settings2)
                            .accessibility_label("环境设置")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.is_registration_window(window) {
                                    this.registration.window_environment = true;
                                    cx.notify();
                                    return;
                                }
                                this.open_settings(window, cx);
                                this.settings.page =
                                    Some(super::super::settings::SettingsPage::Python);
                                this.settings.revision += 1;
                                this.load_registration(window, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_stretch()
                    .gap_3()
                    .child(
                        GroupBox::new()
                            .id("registration-main-panel")
                            .outline()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .content_style(StyleRefinement::default().flex_1().min_h_0().min_w_0())
                            .child(self.render_registration_graph_header(cx))
                            .child(
                                v_flex()
                                    .id("registration-main-scroll")
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .gap_3()
                                    .overflow_y_scroll()
                                    .child(self.render_registration_graph(graph_width, cx))
                                    .when(
                                        current["status"] == "blocked"
                                            && !rv_core::registration::email_already_registered(
                                                &current,
                                            ),
                                        |el| {
                                            el.child(
                                                Alert::warning(
                                                    "registration-blocked",
                                                    format!("已阻塞：{}", failure_label(&current)),
                                                )
                                                .mt_3(),
                                            )
                                        },
                                    )
                                    .when_some(
                                        current["cleanup_warning"].as_str().map(str::to_owned),
                                        |el, message| {
                                            el.child(
                                                Alert::warning("registration-cleanup", message)
                                                    .mt_3(),
                                            )
                                        },
                                    )
                                    .child(self.render_registration_events(email, cx)),
                            ),
                    )
                    .child(self.render_registration_mailboxes(mailbox_width, cx)),
            )
            .into_any_element()
    }
    pub(super) fn render_registration_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        let busy = state.execution.is_some();
        let run = state.selected_run();
        let resume = run.is_some_and(|r| {
            r.has_checkpoint
                && self
                    .selected
                    .is_some_and(|id| r.device_id == id.to_string())
        });
        let selected_resume = resume
            && state
                .resume_node
                .as_ref()
                .is_some_and(|(id, _)| run.is_some_and(|run| &run.id == id));
        let locked = state.loading
            || state.change_ip_busy
            || state.environment_busy
            || state.graph.is_none()
            || self.selected.and_then(|id| self.book.get(id)).is_none()
            || self.read_only;
        let can_start = !locked
            && !busy
            && state
                .emails
                .iter()
                .any(|email| Some(&email.id) == state.selected_email.as_ref())
            && run.is_none();
        let can_batch = !locked
            && !busy
            && state
                .visible_emails()
                .any(|email| state.email_unused(email));
        let pending = state
            .runs
            .iter()
            .rev()
            .find(|run| {
                self.selected
                    .is_some_and(|id| run.device_id == id.to_string())
                    && state.visible_emails().any(|email| email.id == run.email_id)
                    && (run.has_checkpoint || !rv_core::registration::is_settled(&run.projection))
            })
            .and_then(|run| {
                self.selected
                    .map(|device| (run.id.clone(), run.email_id.clone(), device))
            });
        let start_at = state
            .selected_node
            .as_ref()
            .filter(|node| {
                state
                    .graph
                    .as_ref()
                    .and_then(|graph| graph["capabilities"]["manual_starts"].as_array())
                    .is_some_and(|nodes| {
                        nodes
                            .iter()
                            .any(|value| value.as_str() == Some(node.as_str()))
                    })
            })
            .cloned();
        let selected_start = start_at.clone();
        let batch_label = if state.batch_device == self.selected
            && state.batch_import_id == state.selected_import_batch
            && !state.batch_pending.is_empty()
        {
            "继续批次"
        } else {
            "批量开始"
        };
        let actions = if busy {
            Button::new("registration-stop")
                .primary()
                .icon(Spinner::new())
                .label("运行中")
                .disabled(state.stopping)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(execution) = &this.registration.execution {
                        execution.stop.store(true, Ordering::Release);
                        this.registration.stopping = true;
                        cx.notify();
                    }
                }))
                .into_any_element()
        } else {
            DropdownButton::new("registration-actions")
                .primary()
                .disabled(locked || (!can_start && !can_batch && !resume && pending.is_none()))
                .button(
                    Button::new("registration-primary-action")
                        .icon(if resume && !selected_resume {
                            Icon::new(FunctionIcon::Refresh)
                        } else {
                            Icon::new(IconName::Play)
                        })
                        .label(if selected_resume {
                            "开始"
                        } else if resume {
                            "尝试恢复"
                        } else if start_at.is_some() {
                            "从此开始"
                        } else {
                            "开始"
                        })
                        .disabled(if resume { locked } else { !can_start })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if resume {
                                this.start_registration(true, cx);
                            } else {
                                this.start_registration_from(
                                    false,
                                    false,
                                    selected_start.clone(),
                                    cx,
                                );
                            }
                        })),
                )
                .dropdown_menu({
                    let owner = cx.entity();
                    move |menu, _, _| {
                        let batch_owner = owner.clone();
                        let menu = menu.item(
                            PopupMenuItem::new(batch_label)
                                .icon(IconName::Play)
                                .disabled(!can_batch)
                                .on_click(move |_, _, cx| {
                                    batch_owner.update(cx, |this, cx| {
                                        this.start_registration_with(false, true, cx)
                                    })
                                }),
                        );
                        if let Some((id, email_id, device)) = &pending {
                            let resume_owner = owner.clone();
                            let email_id = email_id.clone();
                            let abandon_owner = owner.clone();
                            let id = id.clone();
                            let device = *device;
                            menu.item(
                                PopupMenuItem::new("恢复原记录")
                                    .icon(FunctionIcon::Refresh)
                                    .on_click(move |_, _, cx| {
                                        resume_owner.update(cx, |this, cx| {
                                            this.registration.resume_node = None;
                                            this.registration.selected_email =
                                                Some(email_id.clone());
                                            this.start_registration(true, cx);
                                        })
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("放弃原记录")
                                    .icon(FunctionIcon::Trash)
                                    .on_click(move |_, window, cx| {
                                        abandon_owner.update(cx, |this, cx| {
                                            this.confirm_abandon_registration(
                                                id.clone(),
                                                device,
                                                window,
                                                cx,
                                            )
                                        })
                                    }),
                            )
                        } else {
                            menu
                        }
                    }
                })
                .into_any_element()
        };
        h_flex()
            .items_center()
            .gap_2()
            .when(state.batch_total > 0, |row| {
                row.child(crate::typography::caption(
                    format!("{}/{}", state.batch_finished, state.batch_total),
                    cx,
                ))
            })
            .child(actions)
            .into_any_element()
    }

    fn render_registration_events(
        &self,
        email: Option<&Email>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.registration;
        GroupBox::new()
            .id("registration-history-panel")
            .normal()
            .flex_1()
            .min_h(px(144.))
            .flex_shrink_0()
            .content_style(StyleRefinement::default().flex_1().min_h_0().gap_3().pt_4())
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("registration-logs-icon")
                            .flex()
                            .w_8()
                            .h_8()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(
                                if state.execution.is_some()
                                    && state.selected_run().is_some_and(|run| {
                                        Some(&run.id) == state.active_run.as_ref()
                                            && run.projection["status"] == "running"
                                    })
                                {
                                    Spinner::new()
                                        .small()
                                        .color(theme::accent(cx))
                                        .into_any_element()
                                } else {
                                    Icon::new(FunctionIcon::Logs)
                                        .text_color(theme::muted(cx))
                                        .into_any_element()
                                },
                            ),
                    )
                    .child(
                        div().flex_1().min_w_0().text_xs().child(
                            rv_gpui_chat::selectable_text::selectable_text(
                                SharedString::from(format!(
                                    "registration-credentials-{}",
                                    email.map(|e| e.id.as_str()).unwrap_or("none")
                                )),
                                email
                                    .map(|e| {
                                        format!(
                                            "邮箱：{}   用户名：{}   密码：{}",
                                            e.email,
                                            e.username,
                                            e.password.as_deref().unwrap_or("未保存")
                                        )
                                    })
                                    .unwrap_or_else(|| "请选择邮箱".into()),
                            ),
                        ),
                    ),
            )
            .child(if state.events.is_empty() {
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(Icon::new(FunctionIcon::Recent).text_color(theme::muted(cx)))
                    .child(crate::typography::label("暂无记录", cx))
                    .into_any_element()
            } else {
                div()
                    .id("registration-events")
                    .mr(-rems(0.5))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        uniform_list(
                            "registration-event-items",
                            state.events.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .filter_map(|row| {
                                        this.registration.events.len().checked_sub(row + 1)
                                    })
                                    .map(|index| this.render_registration_event(index, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&state.events_scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&state.events_scroll)
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_registration_event(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        let event = &state.events[index];
        let time = event["timestamp"]
            .as_f64()
            .and_then(|t| chrono::DateTime::from_timestamp(t as i64, 0))
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let progress = match event["status"].as_str() {
            Some("running") => super::projection::event_progress_label(
                &state.events,
                index,
                state.execution.is_some()
                    && state
                        .selected_run()
                        .is_some_and(|run| Some(&run.id) == state.active_run.as_ref()),
            ),
            Some("completed" | "discarded" | "abandoned") => status(event),
            _ => status(event),
        };
        let entry = if event["error"]["code"].is_string()
            && matches!(event["status"].as_str(), Some("blocked" | "discarded"))
        {
            let phase = event["error"]["phase"]
                .as_str()
                .or(event["resume_state"].as_str())
                .or(event["phase"].as_str())
                .unwrap_or("");
            format!("{} · {}", label(phase), failure_label(event))
        } else {
            label(event["phase"].as_str().unwrap_or(""))
        };
        let color = match progress {
            "运行中" => theme::accent(cx),
            "已结束" | "完成" => theme::success(cx),
            "已废弃" => theme::danger(cx),
            "历史记录" | "已放弃" | "已手动放弃原记录" => theme::muted(cx),
            _ => theme::warning(cx),
        };
        let running = progress == "运行中";
        let ended = matches!(progress, "已结束" | "完成");
        let text_color = if ended || matches!(progress, "历史记录" | "已放弃" | "已手动放弃原记录")
        {
            theme::muted(cx)
        } else {
            color
        };
        h_flex()
            .id(SharedString::from(format!(
                "registration-event-row-{index}"
            )))
            .w_full()
            .whitespace_nowrap()
            .min_w_0()
            .items_start()
            .gap_3()
            .py_1()
            .pr_4()
            .rounded(theme::radius_small(cx))
            .when(running, |row| row.bg(theme::selected(cx)))
            .border_b_1()
            .border_color(theme::line(cx))
            .child(
                div()
                    .w_16()
                    .flex_shrink_0()
                    .child(crate::typography::caption(time, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(crate::typography::caption(entry, cx).text_color(theme::ink(cx))),
            )
            .child({
                h_flex()
                    .w_24()
                    .min_w_0()
                    .flex_shrink_0()
                    .items_start()
                    .gap_2()
                    .child(
                        h_flex()
                            .w_4()
                            .h_4()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(if running {
                                Spinner::new().small().color(color).into_any_element()
                            } else if ended {
                                Icon::new(IconName::Check)
                                    .small()
                                    .text_color(color)
                                    .into_any_element()
                            } else {
                                Badge::new()
                                    .dot()
                                    .color(color)
                                    .child(div().w_2().h_2())
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(crate::typography::caption(progress, cx).text_color(text_color)),
                    )
            })
            .into_any_element()
    }

    fn render_registration_mailboxes(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        GroupBox::new()
            .id("registration-mailbox-panel")
            .outline()
            .w(width)
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .content_style(
                StyleRefinement::default()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .gap_3(),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("registration-mailbox-icon")
                            .flex()
                            .w_8()
                            .h_8()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(IconName::Inbox).text_color(theme::muted(cx))),
                    )
                    .child(Tag::secondary().child(state.visible_email_indices.len().to_string()))
                    .child(div().flex_1())
                    .child(
                        DropdownButton::new("registration-import-actions")
                            .outline()
                            .disabled(state.execution.is_some() || state.loading)
                            .button(
                                Button::new("registration-import")
                                    .icon(IconName::FolderOpen)
                                    .label("导入")
                                    .accessibility_label("导入邮箱")
                                    .disabled(self.read_only)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_registration(window, cx)
                                    })),
                            )
                            .dropdown_menu({
                                let owner = cx.entity();
                                let batches = state
                                    .import_batches
                                    .iter()
                                    .map(|batch| (batch.id.clone(), batch.name.clone()))
                                    .collect::<Vec<_>>();
                                let selected = state.selected_import_batch.clone();
                                move |mut menu, _, _| {
                                    for (id, name) in &batches {
                                        let owner = owner.clone();
                                        let id = id.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(name.clone())
                                                .checked(selected.as_ref() == Some(&id))
                                                .on_click(move |_, _, cx| {
                                                    owner.update(cx, |this, cx| {
                                                        this.select_registration_import_batch(
                                                            &id, cx,
                                                        );
                                                    });
                                                }),
                                        );
                                    }
                                    menu
                                }
                            }),
                    ),
            )
            .child(if state.visible_email_indices.is_empty() {
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Inbox)
                            .large()
                            .text_color(theme::muted(cx)),
                    )
                    .child(crate::typography::label("暂无邮箱", cx))
                    .into_any_element()
            } else {
                div()
                    .id("registration-emails")
                    .mx(-rems(0.75))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        uniform_list(
                            "registration-email-items",
                            state.visible_email_indices.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .filter_map(|i| this.registration.visible_email_indices.get(i))
                                    .filter_map(|i| this.registration.emails.get(*i))
                                    .map(|email| this.render_registration_email(email, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&state.emails_scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&state.emails_scroll)
                    .into_any_element()
            })
            .into_any_element()
    }
    fn render_registration_email(&self, email: &Email, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        let id = email.id.clone();
        let result = state
            .runs
            .iter()
            .rev()
            .find(|r| r.email_id == id)
            .map(|r| {
                if r.projection["status"] == "running"
                    && !(state.execution.is_some() && state.active_run.as_ref() == Some(&r.id))
                {
                    "待恢复".to_owned()
                } else {
                    status(&r.projection).to_owned()
                }
            })
            .unwrap_or_else(|| email.imported_status.clone());
        let color = match result.as_str() {
            "完成" | "已注册" => theme::success(cx),
            "运行中" => theme::accent(cx),
            "已阻塞" | "待恢复" | "邮箱已注册" => theme::warning(cx),
            "已废弃" | "已放弃" => theme::danger(cx),
            _ => theme::muted(cx),
        };
        let indicator = Badge::new().dot().color(color).child(div().w_2().h_2());
        ListItem::new(SharedString::from(format!("registration-email-{id}")))
            .w_full()
            .selected(state.selected_email.as_ref() == Some(&id))
            .disabled(state.execution.is_some())
            .child(
                h_flex()
                    .id(SharedString::from(format!(
                        "registration-email-status-{id}"
                    )))
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .w_4()
                            .h_4()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(indicator),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(email.email.clone()),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.registration.resume_node = None;
                this.registration.selected_email = Some(id.clone());
                this.load_registration_events(cx);
                cx.notify();
            }))
            .into_any_element()
    }
}
