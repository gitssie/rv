//! Shipping preparation and explicit confirmation, followed by a native PDF save dialog.
use super::*;
use gpui_component::{
    Disableable, Sizable, WindowExt,
    alert::Alert,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputState},
    v_flex,
};
use rv_business::chat::shipping::{self as service, AddressForm, Preparation, ShippingDraft};

struct Editor {
    draft: ShippingDraft,
    inputs: Vec<Entity<InputState>>,
    generating: bool,
    submitting: bool,
    error: Option<String>,
}
impl Editor {
    fn form(&self, cx: &App) -> AddressForm {
        let value = |i: usize| self.inputs[i].read(cx).value().to_string();
        AddressForm {
            full_name: value(0),
            line_1: value(1),
            line_2: value(2),
            postal_code: value(3),
            city: value(4),
            region: value(5),
            telephone: value(6),
            country_code: "FR".into(),
        }
    }
    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating || self.submitting {
            return;
        }
        self.generating = true;
        self.error = None;
        cx.notify();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = service::address_generator::generate_france().await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.generating = false;
                    match result {
                        Ok(value) => {
                            let form = AddressForm::generated(value);
                            let values = [
                                form.full_name,
                                form.line_1,
                                form.line_2,
                                form.postal_code,
                                form.city,
                                form.region,
                                form.telephone,
                            ];
                            this.error = None;
                            for (input, value) in this.inputs.iter().zip(values) {
                                input.update(cx, |input, cx| input.set_value(value, window, cx));
                            }
                        }
                        Err(error) => this.error = Some(error.to_string()),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }
}
impl AddressBookApp {
    pub(super) fn download_chat_label(
        &mut self,
        conversation: &str,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_chat_window(window)
            || self.read_only
            || self.chat.notifications_open
            || self.chat.offer_busy.contains(message)
        {
            return;
        }
        let Some(c) = self
            .chat
            .selected()
            .filter(|c| c.id == conversation)
            .cloned()
        else {
            return;
        };
        if !self
            .chat
            .accounts
            .iter()
            .any(|a| a.id == c.app_id && a.can_send)
            || !self
                .chat
                .thread
                .messages
                .iter()
                .any(|m| m.id == message && service::has_label_action(m))
        {
            return;
        }
        let message = message.to_owned();
        let key = conversation.to_owned();
        let app = c.app_id;
        self.chat.offer_busy.insert(message.clone());
        cx.notify();
        let paths = self.book.paths().clone();
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = service::prepare(paths, app.clone(), key.clone(), message.clone()).await;
            let _ = this.update(cx, |this, cx| {
                this.chat.offer_busy.remove(&message);
                cx.notify();
            });
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.chat.offer_busy.remove(&message);
                    if !this.is_chat_window(window) || this.chat.selected.as_deref() != Some(&key) {
                        cx.notify();
                        return;
                    }
                    this.shipping_result(result, app, key, message, window, cx);
                });
            });
        })
        .detach();
    }
    fn shipping_result(
        &mut self,
        result: Result<Preparation, String>,
        app: AppId,
        key: String,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Preparation::Pdf(bytes)) => self.save_shipping_pdf(bytes, message, cx),
            Ok(Preparation::Form(draft)) => {
                self.shipping_dialog(app, key, message, draft, window, cx)
            }
            Ok(Preparation::Pending) => self.set_status("面单正在确认中，稍后再次获取即可", cx),
            Err(error) => self.chat_error(error, cx),
        }
        cx.notify();
    }
    fn shipping_dialog(
        &mut self,
        app: AppId,
        key: String,
        message: String,
        draft: ShippingDraft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let a = &draft.address;
        let values = [
            &a.full_name,
            &a.line_1,
            &a.line_2,
            &a.postal_code,
            &a.city,
            &a.region,
            &a.telephone,
        ];
        let inputs = values
            .into_iter()
            .map(|value| cx.new(|cx| InputState::new(window, cx).default_value(value.clone())))
            .collect();
        let editor = cx.new(|_| Editor {
            draft,
            inputs,
            generating: false,
            submitting: false,
            error: None,
        });
        let owner = cx.entity().downgrade();
        let dialog_lifetime = std::rc::Rc::new(());
        window.open_dialog(cx, move |dialog, _, cx| {
            let _keep_dialog_alive = &dialog_lifetime;
            let dialog_marker = std::rc::Rc::downgrade(&dialog_lifetime);
            let state = editor.read(cx);
            let mut content = v_flex().gap_3();
            if !state.draft.carrier.is_empty() {
                content =
                    content.child(crate::typography::caption(state.draft.carrier.clone(), cx));
            }
            if state.draft.needs_address {
                let generate = editor.clone();
                content = content.child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(crate::typography::label("法国发货地址", cx))
                        .child(
                            crate::ui::icon_button(
                                "shipping-generate",
                                crate::assets::FunctionIcon::Refresh,
                                "随机生成",
                            )
                            .tooltip("随机生成")
                            .loading(state.generating)
                            .disabled(state.generating || state.submitting)
                            .on_click(move |_, window, cx| {
                                generate.update(cx, |editor, cx| editor.generate(window, cx))
                            }),
                        ),
                );
                for (i, label) in [
                    (0, "姓名"),
                    (1, "地址"),
                    (2, "地址补充"),
                    (3, "邮编"),
                    (4, "城市"),
                    (5, "地区"),
                ] {
                    content = content.child(crate::ui::field(
                        label,
                        Input::new(&state.inputs[i])
                            .small()
                            .disabled(state.generating || state.submitting),
                        cx,
                    ));
                }
            } else {
                content = content.child(crate::typography::caption("使用本笔面单的发货地址", cx));
            }
            if state.draft.needs_phone {
                content = content.child(crate::ui::field(
                    "电话",
                    Input::new(&state.inputs[6])
                        .small()
                        .disabled(state.generating || state.submitting),
                    cx,
                ));
            }
            if let Some(error) = &state.error {
                content = content.child(Alert::error("shipping-form-error", error.clone()));
            }
            let form = editor.clone();
            let owner = owner.clone();
            let app = app.clone();
            let key = key.clone();
            let message = message.clone();
            dialog
                .title("获取面单")
                .w(gpui::px(380.))
                .child(content)
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("shipping-cancel")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("shipping-confirm")
                                .primary()
                                .label("确认并获取")
                                .loading(state.submitting)
                                .disabled(state.generating || state.submitting)
                                .on_click(move |_, window, cx| {
                                    let values = form.read(cx).form(cx);
                                    let draft = form.read(cx).draft.clone();
                                    if draft.needs_address {
                                        if let Err(error) = values.validate(draft.needs_phone) {
                                            form.update(cx, |editor, cx| {
                                                editor.error = Some(error);
                                                cx.notify();
                                            });
                                            return;
                                        }
                                    }
                                    if draft.needs_phone && values.telephone.trim().is_empty() {
                                        form.update(cx, |editor, cx| {
                                            editor.error = Some("请填写联系电话".into());
                                            cx.notify();
                                        });
                                        return;
                                    }
                                    let _ = owner
                                        .update(cx, |this, cx| {
                                            this.submit_shipping(
                                                app.clone(),
                                                key.clone(),
                                                message.clone(),
                                                draft,
                                                values,
                                                form.clone(),
                                                dialog_marker.clone(),
                                                window,
                                                cx,
                                            )
                                        })
                                        .unwrap_or(false);
                                }),
                        ),
                )
                .close_button(true)
        });
    }
    fn submit_shipping(
        &mut self,
        app: AppId,
        key: String,
        message: String,
        draft: ShippingDraft,
        form: AddressForm,
        editor: Entity<Editor>,
        dialog_marker: std::rc::Weak<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only
            || self
                .chat
                .selected()
                .is_none_or(|c| c.id != key || c.app_id != app)
            || self.chat.offer_busy.contains(&message)
        {
            return false;
        }
        self.chat.offer_busy.insert(message.clone());
        editor.update(cx, |editor, cx| {
            editor.submitting = true;
            editor.error = None;
            cx.notify();
        });
        cx.notify();
        let paths = self.book.paths().clone();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = service::submit(
                paths.clone(),
                app.clone(),
                key.clone(),
                message.clone(),
                draft,
                form,
            )
            .await;
            let refreshed = if result.is_err() && dialog_marker.strong_count() > 0 {
                match service::prepare(paths, app.clone(), key.clone(), message.clone()).await {
                    Ok(Preparation::Form(draft)) => Some(draft),
                    _ => None,
                }
            } else {
                None
            };
            let _ = this.update(cx, |this, cx| {
                this.chat.offer_busy.remove(&message);
                cx.notify();
            });
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.chat.offer_busy.remove(&message);
                    editor.update(cx, |editor, cx| {
                        editor.submitting = false;
                        cx.notify();
                    });
                    if dialog_marker.upgrade().is_some()
                        && this.is_chat_window(window)
                        && this.chat.selected.as_deref() == Some(&key)
                    {
                        if let Some(draft) = refreshed {
                            editor.update(cx, |editor, cx| {
                                editor.draft = draft;
                                cx.notify();
                            });
                        }
                        match result {
                            Err(error) => editor.update(cx, |editor, cx| {
                                editor.error = Some(error);
                                cx.notify();
                            }),
                            Ok(outcome) => {
                                window.close_dialog(cx);
                                this.shipping_result(Ok(outcome), app, key, message, window, cx);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        true
    }
    fn save_shipping_pdf(&mut self, bytes: Vec<u8>, message: String, cx: &mut Context<Self>) {
        let folder = directories::UserDirs::new()
            .map(|d| d.download_dir().unwrap_or(d.home_dir()).to_path_buf())
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let name = format!("Vinted-shipping-{message}.pdf");
        let picker = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            let outcome: Result<bool, String> = async {
                let Some(path) = picker
                    .await
                    .map_err(|_| "保存窗口已关闭")?
                    .map_err(|_| "无法打开保存窗口")?
                else {
                    return Ok(false);
                };
                cx.background_executor()
                    .spawn(async move { std::fs::write(path, bytes) })
                    .await
                    .map_err(|_| "PDF 保存失败")?;
                Ok(true)
            }
            .await;
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(true) => this.set_status("物流 PDF 面单已保存", cx),
                Ok(false) => {}
                Err(error) => this.chat_error(error, cx),
            });
        })
        .detach();
    }
}
