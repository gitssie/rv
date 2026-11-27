use super::*;
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable, IconName, Selectable,
    alert::Alert,
    button::{Button, ButtonVariants},
    group_box::{GroupBox, GroupBoxVariants},
    h_flex,
    scroll::ScrollableElement,
    v_flex,
};
use std::collections::{HashMap, HashSet};

fn label(id: &str) -> String {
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
        _ => return id.replace('_', " "),
    }
    .into()
}
fn status(value: &Value) -> &'static str {
    match value["status"].as_str() {
        Some("running") => "运行中",
        Some("blocked") => "已阻塞",
        Some("completed") => "完成",
        Some("discarded") => "已废弃",
        _ => "等待开始",
    }
}
impl AddressBookApp {
    pub(in crate::app) fn render_registration(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        if state.graph.is_none() && !state.loading {
            return v_flex().flex_1().min_h_0().gap_3()
                .child(crate::typography::label("注册环境配置",cx))
                .child(crate::typography::caption("首次使用：选择已有 uv 或安装 uv，准备 Python 与依赖，再选择手机并导入邮箱清单。",cx))
                .child(div().id("registration-first-setup").flex_1().min_h_0().overflow_y_scroll().child(self.render_registration_environment(cx)))
                .into_any_element();
        }
        let busy = state.execution.is_some();
        let current = state.current().cloned().unwrap_or_default();
        let email = state
            .emails
            .iter()
            .find(|e| Some(&e.id) == state.selected_email.as_ref());
        let run = state.selected_run();
        let resume = run.is_some_and(|r| {
            r.has_checkpoint
                && self
                    .selected
                    .is_some_and(|id| r.device_id == id.to_string())
        });
        let device = self.selected.and_then(|id| self.book.get(id));
        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(crate::typography::label(
                        device
                            .map(|d| d.name.clone())
                            .unwrap_or("请选择手机".into()),
                        cx,
                    ))
                    .child(crate::typography::caption("Vinted 注册", cx))
                    .child(div().flex_1())
                    .child(
                        Button::new("registration-environment")
                            .ghost()
                            .icon(IconName::Settings)
                            .label("环境设置")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_settings(window, cx);
                                this.settings.page =
                                    Some(super::super::settings::SettingsPage::Python);
                                this.settings.revision += 1;
                                this.load_registration(window, cx);
                            })),
                    ),
            )
            .when_some(state.error.clone(), |el, error| {
                el.child(Alert::error("registration-error", error))
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .gap_3()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(crate::typography::label("注册流程", cx))
                                    .child(div().flex_1())
                                    .child(
                                        Button::new("registration-overview")
                                            .ghost()
                                            .label("总览")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.registration.expanded = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("registration-locate")
                                            .ghost()
                                            .icon(IconName::Frame)
                                            .tooltip("展开当前阶段")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let (Some(graph), Some(value)) = (
                                                    &this.registration.graph,
                                                    this.registration.current(),
                                                ) {
                                                    let phase = value["resume_state"]
                                                        .as_str()
                                                        .or(value["phase"].as_str())
                                                        .unwrap_or("");
                                                    this.registration.expanded = graph["nodes"]
                                                        .as_array()
                                                        .and_then(|nodes| {
                                                            nodes
                                                                .iter()
                                                                .find(|n| n["value"] == phase)
                                                        })
                                                        .and_then(|n| n["parent"].as_str())
                                                        .map(Into::into);
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(self.render_registration_graph(cx))
                            .when(current["status"] == "blocked", |el| {
                                el.child(Alert::warning(
                                    "registration-blocked",
                                    format!(
                                        "已阻塞：{}",
                                        current["error"]["code"]
                                            .as_str()
                                            .unwrap_or("请查看执行记录")
                                    ),
                                ))
                            })
                            .when_some(
                                current["cleanup_warning"].as_str().map(str::to_owned),
                                |el, message| {
                                    el.child(Alert::warning("registration-cleanup", message))
                                },
                            )
                            .child(crate::typography::label("执行记录", cx))
                            .child(
                                div()
                                    .id("registration-events")
                                    .max_h(px(180.))
                                    .overflow_y_scroll()
                                    .children(state.events.iter().rev().take(40).map(|event| {
                                        let time = event["timestamp"]
                                            .as_f64()
                                            .and_then(|t| {
                                                chrono::DateTime::from_timestamp(t as i64, 0)
                                            })
                                            .map(|t| {
                                                t.with_timezone(&chrono::Local)
                                                    .format("%H:%M:%S")
                                                    .to_string()
                                            })
                                            .unwrap_or_default();
                                        h_flex()
                                            .gap_3()
                                            .child(crate::typography::caption(time, cx))
                                            .child(div().flex_1().child(label(
                                                event["phase"].as_str().unwrap_or(""),
                                            )))
                                            .child(crate::typography::caption(
                                                event["error"]["code"]
                                                    .as_str()
                                                    .unwrap_or(status(event))
                                                    .to_owned(),
                                                cx,
                                            ))
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .w(px(240.))
                            .min_h_0()
                            .gap_3()
                            .child(crate::typography::label("邮箱清单", cx))
                            .child(
                                Button::new("registration-import")
                                    .outline()
                                    .icon(IconName::FolderOpen)
                                    .label("导入邮箱文本")
                                    .disabled(busy || state.loading || self.read_only)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.import_registration(cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("registration-emails")
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .child(
                                        uniform_list(
                                            "registration-email-items",
                                            state.emails.len(),
                                            cx.processor(
                                                |this, range: std::ops::Range<usize>, _, cx| {
                                                    range
                                                        .filter_map(|i| {
                                                            this.registration.emails.get(i)
                                                        })
                                                        .map(|email| {
                                                            this.render_registration_email(
                                                                email, cx,
                                                            )
                                                        })
                                                        .collect::<Vec<_>>()
                                                },
                                            ),
                                        )
                                        .track_scroll(&state.emails_scroll)
                                        .size_full(),
                                    )
                                    .vertical_scrollbar(&state.emails_scroll),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(crate::typography::caption(
                        if state.stopping {
                            "正在停止并收尾…"
                        } else if busy {
                            "运行中"
                        } else if run.is_some_and(|r| r.has_checkpoint)
                            && current["status"] == "running"
                        {
                            "已有未完成记录"
                        } else {
                            status(&current)
                        },
                        cx,
                    ))
                    .when(state.batch_total>0,|el|el.child(crate::typography::caption(format!("批量 {}/{}",state.batch_finished,state.batch_total),cx)))
                    .child(div().flex_1())
                    .child(Button::new("registration-batch-start").label(if state.batch_device==self.selected&&!state.batch_pending.is_empty(){"继续批次"}else{"批量开始"})
                        .tooltip("按导入顺序执行所有未使用邮箱；阻塞即停止，恢复不重置已提交账号")
                        .disabled(busy||state.loading||state.environment_busy||state.graph.is_none()||device.is_none()||self.read_only||state.environment.proxy_id.is_empty()||!state.emails.iter().any(|e|state.email_unused(e)))
                        .on_click(cx.listener(|this,_,_,cx|this.start_registration_with(false,true,cx))))
                    .child(
                        Button::new("registration-start")
                            .primary()
                            .label("开始")
                            .disabled(
                                busy || state.loading
                                    || state.environment_busy
                                    || state.graph.is_none()
                                    || email.is_none()
                                    || run.is_some()
                                    || device.is_none()
                                    || self.read_only,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.start_registration(false, cx)),
                            ),
                    )
                    .when(busy, |el| {
                        el.child(
                            Button::new("registration-stop")
                                .label("停止")
                                .disabled(state.stopping)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(execution) = &this.registration.execution {
                                        execution.stop.store(true, Ordering::Release);
                                        this.registration.stopping = true;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("registration-resume")
                            .label("尝试恢复")
                            .tooltip(
                                "从原检查点续接；当前批次的后续邮箱在恢复成功后继续，是否可恢复由引擎判断",
                            )
                            .disabled(
                                busy || state.loading
                                    || state.environment_busy
                                    || !resume
                                    || state.graph.is_none()
                                    || self.read_only,
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.start_registration(true, cx)),
                            ),
                    ),
            )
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
            .map(|r| status(&r.projection).to_owned())
            .unwrap_or_else(|| email.imported_status.clone());
        Button::new(SharedString::from(format!("registration-email-{id}")))
            .ghost()
            .w_full()
            .selected(state.selected_email.as_ref() == Some(&id))
            .disabled(state.execution.is_some())
            .child(
                v_flex()
                    .items_start()
                    .child(email.email.clone())
                    .child(crate::typography::caption(result, cx)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.registration.selected_email = Some(id.clone());
                this.load_registration_events(cx);
                cx.notify();
            }))
            .into_any_element()
    }
    fn render_registration_graph(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        let Some(graph) = &state.graph else {
            return v_flex()
                .flex_1()
                .child(Alert::info(
                    "registration-needs-environment",
                    state
                        .environment_message
                        .clone()
                        .unwrap_or("请先准备 Python 环境以读取实际流程图".into()),
                ))
                .into_any_element();
        };
        let nodes = graph["nodes"].as_array().cloned().unwrap_or_default();
        let by_id = nodes
            .iter()
            .filter_map(|n| Some((n["id"].as_str()?.to_owned(), n)))
            .collect::<HashMap<_, _>>();
        let visible = nodes
            .iter()
            .filter(|n| {
                if let Some(parent) = &state.expanded {
                    n["parent"].as_str() == Some(parent)
                } else {
                    n["parent"].is_null()
                }
            })
            .collect::<Vec<_>>();
        let ids = visible
            .iter()
            .filter_map(|n| n["id"].as_str())
            .collect::<HashSet<_>>();
        let current = state.current().cloned().unwrap_or_default();
        let phase = current["phase"].as_str().unwrap_or("");
        let original = current["resume_state"]
            .as_str()
            .or(current["error"]["phase"].as_str())
            .unwrap_or(phase);
        let active = nodes.iter().find(|n| n["value"] == phase);
        let parent = active.and_then(|n| n["parent"].as_str());
        // Geometry belongs only to the graph viewport; node controls retain the
        // library's default height, padding, typography and selection appearance.
        let columns = 3usize;
        let positions = visible
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                Some((
                    n["id"].as_str()?.to_owned(),
                    (
                        24. + (i % columns) as f32 * 210.,
                        24. + (i / columns) as f32 * 100.,
                    ),
                ))
            })
            .collect::<HashMap<_, _>>();
        let mut lines = Vec::new();
        let mut seen = HashSet::new();
        if let Some(edges) = graph["edges"].as_array() {
            for edge in edges {
                let Some(source) = edge["source"].as_str() else {
                    continue;
                };
                for target in edge["targets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    let collapse = |id: &str| -> Option<String> {
                        let node = by_id.get(id)?;
                        if state.expanded.is_some() {
                            ids.contains(id).then(|| id.into())
                        } else {
                            Some(node["parent"].as_str().unwrap_or(id).into())
                        }
                    };
                    if let (Some(a), Some(b)) = (collapse(source), collapse(target)) {
                        if (a == b && source != target) || !seen.insert((a.clone(), b.clone())) {
                            continue;
                        }
                        if let (Some(&from), Some(&to)) = (positions.get(&a), positions.get(&b)) {
                            lines.push((from, to));
                        }
                    }
                }
            }
        }
        let line_color = crate::theme::line(cx);
        let height = ((visible.len().div_ceil(columns)) * 100 + 48) as f32;
        let mut diagram = div().relative().w(px(660.)).h(px(height)).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    for ((x, y), (tx, ty)) in &lines {
                        let mut path = PathBuilder::stroke(px(1.));
                        let from =
                            point(bounds.left() + px(*x + 170.), bounds.top() + px(*y + 16.));
                        let to = point(bounds.left() + px(*tx), bounds.top() + px(*ty + 16.));
                        path.move_to(from);
                        if x == tx && y == ty {
                            path.line_to(from + point(px(18.), px(0.)));
                            path.line_to(from + point(px(18.), px(-24.)));
                            path.line_to(to + point(px(-10.), px(-24.)));
                            path.line_to(to + point(px(-10.), px(0.)));
                        } else {
                            let mid = (from.x + to.x) / 2.;
                            path.line_to(point(mid, from.y));
                            path.line_to(point(mid, to.y));
                        }
                        path.line_to(to);
                        path.line_to(to + point(px(-5.), px(-4.)));
                        path.move_to(to);
                        path.line_to(to + point(px(-5.), px(4.)));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, line_color);
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        );
        for node in &visible {
            let id = node["id"].as_str().unwrap_or("").to_owned();
            let (x, y) = positions[&id];
            let selected = node["value"] == phase || parent == Some(id.as_str());
            let blocked = phase == "blocked"
                && (node["value"] == original
                    || by_id
                        .values()
                        .any(|n| n["value"] == original && n["parent"] == id));
            let compound = nodes.iter().any(|n| n["parent"] == id);
            let selected_id = id.clone();
            diagram = diagram.child(
                div().absolute().left(px(x)).top(px(y)).w(px(170.)).child(
                    Button::new(SharedString::from(format!("registration-node-{id}")))
                        .outline()
                        .w_full()
                        .selected(selected)
                        .icon(if blocked {
                            IconName::Info
                        } else if compound {
                            IconName::Folder
                        } else {
                            IconName::File
                        })
                        .label(label(&id))
                        .tooltip(format!(
                            "{}{}",
                            node["value"].as_str().unwrap_or(""),
                            if compound { " · 点击展开" } else { "" }
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.registration.selected_node = Some(selected_id.clone());
                            if compound {
                                this.registration.expanded = Some(selected_id.clone());
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_2()
            .when_some(state.expanded.clone(), |el, id| {
                el.child(crate::typography::caption(
                    format!("{} · 展示原定义内部转移，跨阶段路径见总览", label(&id)),
                    cx,
                ))
            })
            .child(
                div()
                    .id("registration-graph-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .child(diagram),
            )
            .when_some(
                state
                    .selected_node
                    .as_ref()
                    .and_then(|id| by_id.get(id))
                    .copied(),
                |el, node| {
                    let id = node["id"].as_str().unwrap_or("");
                    let edges = graph["edges"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|e| e["source"] == id)
                        .map(|e| {
                            let target = e["targets"]
                                .as_array()
                                .map(|v| {
                                    v.iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                })
                                .unwrap_or_default();
                            format!(
                                "{} → {} [{}]",
                                e["event"].as_str().unwrap_or(""),
                                if target.is_empty() {
                                    "原地处理"
                                } else {
                                    &target
                                },
                                e["guards"]
                                    .as_array()
                                    .map(|v| v
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(", "))
                                    .unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>();
                    el.child(
                        GroupBox::new()
                            .outline()
                            .child(crate::typography::label(label(id), cx))
                            .child(
                                div()
                                    .id("registration-node-detail")
                                    .max_h(px(100.))
                                    .overflow_y_scroll()
                                    .children(
                                        edges
                                            .into_iter()
                                            .map(|text| crate::typography::caption(text, cx)),
                                    ),
                            ),
                    )
                },
            )
            .into_any_element()
    }
}
