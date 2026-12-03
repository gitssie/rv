//! Registration owns one controller and worker; this window only hosts its UI.
use super::*;
use crate::{assets::FunctionIcon, theme};
use gpui_component::{
    Icon, Root, TitleBar,
    button::{Button, ButtonVariants},
    v_flex,
};

struct RegistrationWindow {
    owner: Entity<AddressBookApp>,
    _updates: Subscription,
    _appearance: Subscription,
    controls: crate::window_controls::WindowControls,
    focus: FocusHandle,
}

impl RegistrationWindow {
    fn new(owner: Entity<AddressBookApp>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let updates = cx.observe(&owner, |_, _, cx| cx.notify());
        let themed = owner.clone();
        let appearance = window.observe_window_appearance(move |window, cx| {
            theme::apply(themed.read(cx).book.prefs().theme, window, cx);
        });
        let released = owner.clone();
        let id = window.window_handle().window_id();
        cx.on_release(move |_, cx| {
            cx.defer(move |cx| {
                released.update(cx, |app, cx| {
                    if app
                        .registration
                        .window
                        .is_some_and(|handle| handle.window_id() == id)
                    {
                        app.registration.window = None;
                        app.registration.window_environment = false;
                        app.registration.component_dialog = None;
                        app.registration.input_subscription = None;
                        if !app.registration.import_saving {
                            app.registration.sequence += 1;
                            app.registration.loading = false;
                            app.registration.import_draft = None;
                        }
                        if matches!(app.modal, Modal::RegistrationImport) {
                            app.modal = Modal::None;
                        }
                        // Keep execution, cancellation flag, event receiver and
                        // environment operation alive in the application owner.
                        cx.notify();
                    }
                });
            });
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            owner,
            _updates: updates,
            _appearance: appearance,
            controls: Default::default(),
            focus,
        }
    }
}

impl Render for RegistrationWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.controls.sync(window, theme::is_dark(cx));
        let width = window.viewport_size().width - px(32.);
        let content = self.owner.update(cx, |app, cx| {
            app.sync_component_dialog(window, cx);
            app.notify_status(window, cx);
            if app.registration.window_environment {
                v_flex()
                    .size_full()
                    .min_h_0()
                    .gap_3()
                    .child(
                        Button::new("registration-environment-back")
                            .ghost()
                            .icon(gpui_component::IconName::ArrowLeft)
                            .label("返回注册")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.registration.window_environment = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("registration-window-environment")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(app.render_registration_environment(cx)),
                    )
                    .into_any_element()
            } else {
                app.render_registration(width, cx)
            }
        });
        v_flex()
            .id("registration-window")
            .role(Role::Group)
            .aria_label("注册窗口")
            .size_full()
            .relative()
            .bg(theme::surface(cx))
            .text_sm()
            .key_context("RegistrationWindow")
            .track_focus(&self.focus)
            .on_action(|_: &crate::actions::RegistrationClose, window, _| window.remove_window())
            .on_action(|_: &crate::actions::QuitApp, _, cx| cx.quit())
            .on_action(cx.listener(|this, _: &crate::actions::CloseModal, _, cx| {
                this.owner.update(cx, |app, cx| app.close_modal(cx));
            }))
            .child(TitleBar::new().child(Icon::new(FunctionIcon::Registration)))
            .child(v_flex().flex_1().min_w_0().min_h_0().p_4().child(content))
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}

impl AddressBookApp {
    pub(in crate::app) fn is_registration_window(&self, window: &Window) -> bool {
        self.registration
            .window
            .is_some_and(|handle| handle.window_id() == window.window_handle().window_id())
    }

    pub(super) fn bind_registration_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = window.window_handle().window_id();
        if self.registration.input_window == id && self.registration.input_subscription.is_some() {
            return;
        }
        let url = self.registration.change_ip_url.read(cx).value().to_string();
        let batch_name = self
            .registration
            .import_batch_name
            .read(cx)
            .value()
            .to_string();
        self.registration.input_subscription = None;
        self.registration.change_ip_url = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("换 IP URL（必填）");
            input.set_value(url, window, cx);
            input
        });
        self.registration.import_batch_name = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("留空按日期时间命名");
            input.set_value(batch_name, window, cx);
            input
        });
        self.registration.input_window = id;
        // Discard only an obsolete UI load, never the active execution.
        if !self.registration.import_saving {
            self.registration.sequence += 1;
            self.registration.loading = false;
        }
        self.subscribe_registration(window, cx);
    }

    pub(in crate::app) fn reload_registration_window(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.registration.window else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| app.load_registration(window, cx));
            });
        })
        .detach();
    }

    pub(super) fn attach_registration_window(&mut self, cx: &mut Context<Self>) {
        if self.registration.window_opening
            || self.registration.import_saving
            || self.registration.loading
            || self.registration.import_draft.is_some()
        {
            return;
        }
        let (Some(source), Some(main)) = (self.registration.window, self.registration.main_window)
        else {
            return;
        };
        self.registration.window_opening = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = main.update(cx, |_, window, cx| {
                let moved = this
                    .update(cx, |app, cx| {
                        if app.registration.window != Some(source) {
                            return false;
                        }
                        // Detach the UI handle before closing its window, so the
                        // old view's release callback cannot clear the new inputs.
                        app.registration.window = None;
                        app.registration.window_opening = false;
                        app.registration.window_environment = false;
                        app.registration.component_dialog = None;
                        app.registration.open = true;
                        app.settings.page = None;
                        app.bind_registration_inputs(window, cx);
                        app.focus.focus(window, cx);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if moved {
                    window.activate_window();
                }
                moved
            });
            if matches!(result, Ok(true)) {
                let _ = source.update(cx, |_, window, _| window.remove_window());
            } else {
                let _ = this.update(cx, |app, cx| {
                    app.registration.window_opening = false;
                    if result.is_err() {
                        app.set_error_status("主窗口已不可用，注册任务继续在当前窗口执行", cx);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(in crate::app) fn open_registration_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.registration.window_opening || self.registration.import_saving {
            return;
        }
        self.registration.window_opening = true;
        let existing = self.registration.window;
        let viewport = window.viewport_size();
        let bounds = Bounds::centered(
            None,
            size(viewport.width.max(px(800.)), viewport.height.max(px(520.))),
            cx,
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let Some(owner) = this.upgrade() else { return };
            if let Some(handle) = existing {
                if handle
                    .update(cx, |_, window, cx| {
                        owner.update(cx, |app, cx| {
                            app.registration.window_opening = false;
                            cx.notify();
                        });
                        window.activate_window();
                    })
                    .is_ok()
                {
                    return;
                }
            }
            let result = cx.open_window(
                {
                    let mut options = TitleBar::window_options();
                    if let Some(titlebar) = options.titlebar.as_mut() {
                        titlebar.title = Some(SharedString::default());
                    }
                    options.window_bounds = Some(WindowBounds::Windowed(bounds));
                    options.window_min_size = Some(size(px(800.), px(520.)));
                    options.app_id = Some("app.rv.viewer".into());
                    options
                },
                move |window, cx| {
                    owner.update(cx, |app, cx| {
                        app.registration.window = Some(
                            window
                                .window_handle()
                                .downcast::<Root>()
                                .expect("registration Root window"),
                        );
                        app.registration.window_opening = false;
                        app.registration.window_environment = false;
                        app.registration.open = false;
                        app.bind_registration_inputs(window, cx);
                        theme::apply(app.book.prefs().theme, window, cx);
                        if app.registration.execution.is_none() {
                            app.load_registration(window, cx);
                        }
                        cx.notify();
                    });
                    let view = cx.new(|cx| RegistrationWindow::new(owner, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            if let Err(error) = result {
                let _ = this.update(cx, |app, cx| {
                    app.registration.window_opening = false;
                    app.set_error_status(format!("打开注册窗口失败：{error}"), cx);
                });
            }
        })
        .detach();
    }
}
