//! Settings are passive until the customer explicitly enables maintenance.
use super::*;
use crate::{
    assets::{AppActionIcon, FunctionIcon},
    theme,
    typography::{caption, label},
};
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable, Icon, Sizable, StyledExt,
    badge::Badge,
    group_box::{GroupBox, GroupBoxVariants},
    input::{InputEvent, Textarea, TextareaState},
    progress::Progress,
    select::Select,
    separator::Separator,
    switch::Switch,
};
use rv_runtime::maintenance::{self, Action, Device, Event, Operation};
use std::time::Duration;

pub(super) struct View {
    input: Entity<TextareaState>,
    select: Entity<SelectState<Vec<String>>>,
    devices: Vec<Device>,
    checked: bool,
    ready: bool,
    saved: bool,
    active: bool,
    starting: bool,
    progress: Option<f32>,
    message: String,
    config_error: Option<String>,
    operation: Option<Operation>,
}
impl View {
    pub(super) fn new(window: &mut Window, cx: &mut Context<AddressBookApp>) -> Self {
        cx.on_app_quit(|app, _| {
            app.settings.maintenance.operation.take();
            async {}
        })
        .detach();
        let select = cx.new(|cx| SelectState::new(Vec::<String>::new(), None, window, cx));
        cx.subscribe(&select, |_, _, _: &SelectEvent<Vec<String>>, cx| {
            cx.notify()
        })
        .detach();
        Self {
            input: editor(window, cx),
            select,
            devices: vec![],
            checked: false,
            ready: false,
            saved: false,
            active: false,
            starting: false,
            progress: None,
            message: String::new(),
            config_error: None,
            operation: None,
        }
    }
    fn selected(&self, cx: &App) -> Option<Device> {
        let name = self.select.read(cx).selected_value()?;
        self.devices.iter().find(|d| &d.label == name).cloned()
    }
    fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<AddressBookApp>) {
        match event {
            Event::Stage(stage, value) => {
                self.progress = Some(value * 100.);
                self.message = stage.into()
            }
            Event::Ready => {
                self.ready = true;
                self.progress = None;
                self.message = "正在检测 USB 设备".into()
            }
            Event::Devices(devices) => {
                let items = devices.iter().map(|d| d.label.clone()).collect::<Vec<_>>();
                self.select.update(cx, |state, cx| {
                    state.set_selected_index(None, window, cx);
                    state.set_items(items, window, cx);
                    if devices.len() == 1 {
                        state.set_selected_value(&devices[0].label, window, cx);
                    }
                });
                self.devices = devices;
                self.message = if self.devices.is_empty() {
                    "请通过 USB 连接手机，然后刷新。"
                } else {
                    ""
                }
                .into();
            }
            Event::Started => {
                self.active = true;
                self.starting = false;
                self.message.clear()
            }
            Event::Finished(result) => {
                self.operation = None;
                self.progress = None;
                if self.active || self.starting || !self.ready {
                    self.message = if self.ready {
                        "隧道已关闭"
                    } else {
                        "尚未安装"
                    }
                    .into()
                }
                self.active = false;
                self.starting = false;
                if let Err(err) = result {
                    self.message = err;
                }
            }
        }
    }
}
fn editor(window: &mut Window, cx: &mut Context<AddressBookApp>) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(8)
            .placeholder("粘贴配置内容，或从文件导入")
    });
    cx.subscribe(&input, |app, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            app.settings.maintenance.config_error = None;
            cx.notify()
        }
    })
    .detach();
    input
}
impl AddressBookApp {
    fn maintenance_run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let view = &mut self.settings.maintenance;
        if view.operation.is_some() || self.read_only {
            return;
        }
        view.starting = matches!(action, Action::Start(..));
        if !view.starting {
            view.ready = false;
            view.devices.clear();
        }
        view.checked = true;
        view.message = if view.starting {
            "正在连接手机"
        } else {
            "正在检查运行环境"
        }
        .into();
        view.operation = Some(Operation::start(&self.book.paths().root, action));
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let running = this.update_in(cx, |this, window, cx| {
                    let view = &mut this.settings.maintenance;
                    while let Some(op) = &view.operation {
                        let event = match op.events.try_recv() {
                            Ok(e) => e,
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(_) => Event::Finished(Err("隧道任务已中断".into())),
                        };
                        view.handle(event, window, cx);
                        cx.notify();
                    }
                    view.operation.is_some()
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
    fn maintenance_toggle(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let view = &mut self.settings.maintenance;
        if !on {
            if let Some(op) = &view.operation {
                op.stop();
                view.message = "正在停止".into();
                cx.notify()
            }
            return;
        }
        let Some(device) = view.selected(cx) else {
            return;
        };
        match self.book.paths().maintenance_config() {
            Ok(Some(text)) => self.maintenance_run(Action::Start(device, text), window, cx),
            _ => {
                view.saved = false;
                view.config_error = Some("请重新保存隧道配置".into());
                cx.notify()
            }
        }
    }
    fn maintenance_save(&mut self, clear: bool, window: &mut Window, cx: &mut Context<Self>) {
        let view = &mut self.settings.maintenance;
        if self.read_only || view.active || view.starting {
            return;
        }
        let text = view.input.read(cx).value();
        let value = if clear { "" } else { text.as_ref() };
        if !clear && let Err(err) = maintenance::validate(value) {
            view.config_error = Some(err);
            cx.notify();
            return;
        }
        if self.book.paths().save_maintenance_config(value).is_ok() {
            view.saved = !clear;
            view.input = editor(window, cx);
            view.config_error = None;
        } else {
            view.config_error = Some("无法保存隧道配置".into());
        }
        cx.notify()
    }
    fn maintenance_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("导入隧道配置".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { maintenance::import(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let view = &mut this.settings.maintenance;
                if this.read_only || view.active || view.starting {
                    return;
                }
                match result {
                    Ok(text) => {
                        view.input
                            .update(cx, |s, cx| s.set_value(text.to_string(), window, cx));
                        view.config_error = None
                    }
                    Err(e) => view.config_error = Some(e),
                }
                cx.notify()
            });
        })
        .detach();
    }
    pub(super) fn render_maintenance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.settings.maintenance.checked && !self.read_only {
            self.settings.maintenance.saved =
                matches!(self.book.paths().maintenance_config(), Ok(Some(_)));
            self.maintenance_run(Action::Check, window, cx);
        }
        let v = &self.settings.maintenance;
        let busy = v.operation.is_some();
        let locked = self.read_only || v.active || v.starting;
        let pending = !v.input.read(cx).value().is_empty();
        let can_start =
            v.ready && v.saved && !pending && v.selected(cx).is_some() && !busy && !self.read_only;
        let (status, color) = if v.active {
            ("隧道已启用", theme::success(cx))
        } else if v.starting {
            ("正在连接", theme::warning(cx))
        } else if busy {
            (
                if v.progress.is_some() {
                    "正在安装"
                } else {
                    "正在检测"
                },
                theme::muted(cx),
            )
        } else if v.ready {
            ("环境已就绪", theme::success(cx))
        } else {
            ("环境未就绪", theme::muted(cx))
        };
        v_flex()
            .id("settings-maintenance")
            .debug_selector(|| "settings-maintenance".into())
            .gap_6()
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(FunctionIcon::Smartphone))
                            .child(div().font_semibold().child(label("USB 隧道", cx))),
                    )
                    .child(
                        h_flex()
                            .id("maintenance-status")
                            .debug_selector(|| "maintenance-status".into())
                            .gap_2()
                            .child(Badge::new().dot().color(color).child(div().w_2().h_2()))
                            .child(caption(status, cx)),
                    ),
            )
            .child(
                GroupBox::new()
                    .outline()
                    .when(!v.message.is_empty() || !v.ready, |panel| {
                        panel.child(
                            h_flex()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(caption(v.message.clone(), cx)),
                                )
                                .when(!v.ready && !busy, |r| {
                                    r.child(
                                        Button::new("install-maintenance")
                                            .primary()
                                            .label("安装运行环境")
                                            .disabled(self.read_only)
                                            .on_click(cx.listener(|app, _, w, cx| {
                                                app.maintenance_run(Action::Install, w, cx)
                                            })),
                                    )
                                })
                                .when(busy && !v.active && !v.starting, |r| {
                                    r.child(
                                        Button::new("cancel-maintenance").label("取消").on_click(
                                            cx.listener(|app, _, w, cx| {
                                                app.maintenance_toggle(false, w, cx)
                                            }),
                                        ),
                                    )
                                }),
                        )
                    })
                    .when_some(v.progress, |el, p| {
                        el.child(Progress::new("maintenance-progress").value(p))
                    })
                    .when(v.ready, |el| {
                        el.child(
                            h_flex()
                                .gap_3()
                                .child(label("USB 设备", cx))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Select::new(&v.select)
                                            .placeholder(if v.devices.is_empty() {
                                                "未检测到手机"
                                            } else {
                                                "请选择手机"
                                            })
                                            .disabled(busy || v.devices.is_empty())
                                            .accessibility_label("USB 设备"),
                                    ),
                                )
                                .child(
                                    crate::ui::icon_button(
                                        "scan-usb",
                                        FunctionIcon::Refresh,
                                        "刷新 USB 设备",
                                    )
                                    .disabled(busy || self.read_only)
                                    .on_click(cx.listener(
                                        |app, _, w, cx| app.maintenance_run(Action::Check, w, cx),
                                    )),
                                ),
                        )
                    })
                    .child(Separator::horizontal())
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(label("启用隧道", cx))
                                    .child(caption(
                                        "开启后，对方可远程操作所选手机。关闭开关即可断开。",
                                        cx,
                                    )),
                            )
                            .child(
                                Switch::new("enable-maintenance")
                                    .checked(v.active || v.starting)
                                    .disabled(!can_start && !v.active && !v.starting)
                                    .on_click(cx.listener(|app, value: &bool, w, cx| {
                                        app.maintenance_toggle(*value, w, cx)
                                    })),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .child(div().font_semibold().child(label("隧道配置", cx)))
                                    .when(pending, |row| row.child(caption("未保存", cx)))
                                    .when(v.saved && !pending, |row| {
                                        row.child(
                                            h_flex()
                                                .id("maintenance-saved")
                                                .debug_selector(|| "maintenance-saved".into())
                                                .gap_1()
                                                .child(
                                                    Icon::new(IconName::Check)
                                                        .small()
                                                        .text_color(theme::success(cx)),
                                                )
                                                .child(caption("已保存", cx)),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("import-maintenance")
                                    .icon(IconName::FolderOpen)
                                    .label("导入配置")
                                    .disabled(locked)
                                    .on_click(
                                        cx.listener(|app, _, w, cx| app.maintenance_import(w, cx)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("maintenance-editor")
                            .debug_selector(|| "maintenance-editor".into())
                            .w_full()
                            .flex_shrink_0()
                            .child(
                                Textarea::new(&v.input)
                                    .h(rems(16.))
                                    .overflow_hidden()
                                    .aria_label("隧道配置")
                                    .disabled(locked),
                            ),
                    )
                    .when_some(v.config_error.clone(), |el, error| {
                        el.child(caption(error, cx).text_color(theme::warning(cx)))
                    })
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .child(
                                        Icon::new(AppActionIcon::Lock)
                                            .small()
                                            .text_color(theme::muted(cx)),
                                    )
                                    .child(caption("配置仅保存在本机", cx)),
                            )
                            .when(v.saved, |el| {
                                el.child(
                                    Button::new("clear-maintenance")
                                        .label("清除配置")
                                        .disabled(locked)
                                        .on_click(cx.listener(|app, _, w, cx| {
                                            app.maintenance_save(true, w, cx)
                                        })),
                                )
                            })
                            .child(
                                Button::new("save-maintenance")
                                    .primary()
                                    .label("保存配置")
                                    .disabled(locked || !pending)
                                    .on_click(cx.listener(|app, _, w, cx| {
                                        app.maintenance_save(false, w, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsPage;
    use gpui::{TestAppContext, px, size};
    #[gpui::test]
    fn maintenance_settings_do_not_start_a_session(cx: &mut TestAppContext) {
        let (app, cx, _dir) = crate::app::ui_tests::setup(cx, vec![]);
        cx.simulate_resize(size(px(1100.), px(800.)));
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_settings(window, cx);
                app.select_settings_page(SettingsPage::Maintenance, window, cx);
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("settings-maintenance").is_some());
        let status = cx.debug_bounds("maintenance-status").unwrap();
        assert!(cx.debug_bounds("maintenance-saved").is_none());
        let editor = cx.debug_bounds("maintenance-editor").unwrap();
        assert!(status.bottom() < editor.top());
        assert!(editor.size.height >= px(160.), "editor bounds: {editor:?}");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                assert!(!app.settings.maintenance.active);
                let view = &mut app.settings.maintenance;
                view.input
                    .update(cx, |s, cx| s.set_value("invalid", window, cx));
                app.maintenance_save(false, window, cx);
                assert!(app.book.paths().maintenance_config().unwrap().is_none());
                assert!(app.settings.maintenance.config_error.is_some());
                let key="AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
                let config=format!("[Interface]\nAddress=192.0.2.2/32\nPrivateKey={key}\n[Peer]\nPublicKey={key}\nEndpoint=example.invalid:51820\n[TCPServerTunnel]\nListenPort=2222\nTarget=127.0.0.1:2222");
                app.settings.maintenance.input.update(cx,|s,cx|s.set_value(config,window,cx));
                app.maintenance_save(false,window,cx);
                assert!(app.settings.maintenance.input.read(cx).value().is_empty());
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("maintenance-saved").is_some());
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.settings
                    .maintenance
                    .input
                    .update(cx, |s, cx| s.set_value("draft", window, cx));
                cx.notify();
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("maintenance-saved").is_none());
    }
}
