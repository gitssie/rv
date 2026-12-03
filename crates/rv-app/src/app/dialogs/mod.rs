//! Modal overlay and routing; form content lives in sibling modules.
mod connection;
pub(in crate::app) mod widgets;
use super::{AddressBookApp, Modal};
use crate::theme;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::{
    StyledExt,
    button::{Button, ButtonVariants as _},
    dialog::Dialog,
    h_flex, v_flex,
};
impl AddressBookApp {
    fn render_shop_dialog(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(app) = &self.home.editing else {
            return div().into_any_element();
        };
        let renderer = self.home.plugins.for_bundle(&app.bundle_id);
        v_flex()
            .id("shop-panel")
            .h(px(
                (f32::from(window.viewport_size().height) - 120.).clamp(160., 320.)
            ))
            .min_h_0()
            .text_sm()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .flex_shrink_0()
                    .child(self.virtual_app_avatar(app))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_semibold()
                                            .text_ellipsis()
                                            .child(renderer.display_title(app)),
                                    )
                                    .child(self.render_shop_operations(cx))
                                    .child(
                                        Button::new("shop-close")
                                            .debug_selector(|| "shop-close".into())
                                            .ghost()
                                            .icon(gpui_component::IconName::Close)
                                            .tooltip("关闭店铺详情")
                                            .accessibility_label("关闭店铺详情")
                                            .on_click(
                                                cx.listener(|this, _, _, cx| this.close_modal(cx)),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .child(self.render_execution_indicator(&app.id, cx))
                                    .child(renderer.profile_details(app, self.book.paths(), cx))
                                    .child(div().flex_1())
                                    .child(self.render_shop_token_expirations(cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .id("shop-scroll")
                    .flex_1()
                    .min_h_0()
                    .child(self.render_business_data(cx)),
            )
            .into_any_element()
    }
    pub(super) fn render_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Modal::PhoneControl(id) = self.modal {
            let Some(control) = self.home.controls.get(&id) else {
                return div().into_any_element();
            };
            return div()
                .id("phone-control-overlay")
                .occlude()
                .absolute()
                .inset_0()
                .pt(px(40.))
                .bg(theme::scrim())
                .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx)))
                .child(
                    div()
                        .id("phone-control-body")
                        .size_full()
                        .relative()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(control.view.clone()),
                )
                .into_any_element();
        }
        if matches!(self.modal, Modal::Shop) {
            return div().into_any_element();
        }
        div().into_any_element()
    }
    fn configure_standard_dialog(
        &self,
        dialog: Dialog,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let owner = cx.entity();
        if matches!(self.modal, Modal::Shop) {
            return dialog
                .width(px((f32::from(window.viewport_size().width) - 32.).min(640.)))
                .max_h(relative(0.9))
                .close_button(false)
                .child(self.render_shop_dialog(window, cx))
                .on_close(move |_, _, cx| owner.update(cx, |this, cx| this.close_modal(cx)));
        }
        let (title, subtitle): (&str, Option<String>) = match &self.modal {
            Modal::Connection => {
                if self.editing.is_some() {
                    ("编辑连接", None)
                } else {
                    ("新增连接", None)
                }
            }
            Modal::DeleteConfirm { name, .. } => {
                ("删除连接", Some(format!("确定删除“{name}”吗？")))
            }
            Modal::AppDelete => ("删除卡片", None),
            Modal::RegistrationImport => ("导入邮箱", None),
            Modal::App | Modal::Shop => (self.app_editor_title(), None),
            Modal::None | Modal::PhoneControl(_) => return dialog,
        };

        let body: AnyElement = match &self.modal {
            Modal::Connection => self.render_connection_dialog(cx),
            Modal::RegistrationImport => self.render_registration_import(cx),
            Modal::AppDelete => div().into_any_element(),
            Modal::DeleteConfirm { id, .. } => {
                let id = *id;
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::muted(cx))
                            .child("已保存的密码和画面预览也会一并删除。"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::muted(cx))
                            .child("此操作无法撤销。"),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .pt_3()
                            .border_t_1()
                            .border_color(theme::line(cx))
                            .gap_2()
                            .child(
                                Button::new("del-cancel")
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
                            )
                            .child(Button::new("del-ok").danger().label("删除").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.confirm_delete(id, cx);
                                }),
                            )),
                    )
                    .into_any_element()
            }
            Modal::App | Modal::Shop => self.render_app_editor(cx),
            Modal::None | Modal::PhoneControl(_) => div().into_any_element(),
        };

        let footer = match self.modal {
            Modal::Connection => self.render_connection_footer(cx),
            Modal::RegistrationImport => self.render_registration_import_footer(cx),
            Modal::App => self.render_app_editor_footer(cx),
            _ => div().into_any_element(),
        };
        let owner = cx.entity();
        let confirm_owner = owner.clone();
        let cancel_owner = owner.clone();
        let content = v_flex()
            .id("modal-card")
            .text_sm()
            .debug_selector(|| "modal-card".into())
            .when_some(subtitle, |el, subtitle| el.child(subtitle))
            .child(body);
        dialog
            .max_h(relative(0.9))
            .title(title)
            .child(content)
            .footer(footer)
            .close_button(!self.credential_busy && !self.registration.import_saving)
            .keyboard(!self.credential_busy && !self.registration.import_saving)
            .overlay_closable(!self.credential_busy && !self.registration.import_saving)
            .on_ok(move |_, window, cx| {
                confirm_owner.update(cx, |this, cx| match this.modal {
                    Modal::Connection => this.submit_connect(false, window, cx),
                    Modal::App => this.save_app_card(cx),
                    Modal::RegistrationImport => this.confirm_registration_import(window, cx),
                    _ => {}
                });
                false
            })
            .on_cancel(move |_, _, cx| {
                cancel_owner.update(cx, |this, cx| {
                    if this.credential_busy || this.registration.import_saving {
                        return false;
                    }
                    this.close_modal(cx);
                    true
                })
            })
            .on_close(move |_, _, cx| owner.update(cx, |this, cx| this.close_modal(cx)))
    }
    pub(super) fn sync_component_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::WindowExt;
        let registration_window = self.is_registration_window(window);
        // Each native window owns its own component modal stack.
        if !registration_window
            && self.registration.window.is_some()
            && matches!(self.modal, Modal::RegistrationImport)
        {
            return;
        }
        let kind = match self.modal {
            Modal::Connection => Some(1),
            Modal::RegistrationImport => Some(7),
            Modal::DeleteConfirm { .. } => Some(2),
            Modal::App => Some(4),
            Modal::AppDelete => Some(5),
            Modal::Shop => Some(6),
            _ => None,
        };
        let kind = if registration_window && !matches!(self.modal, Modal::RegistrationImport) {
            None
        } else {
            kind
        };
        let current = if registration_window {
            &mut self.registration.component_dialog
        } else {
            &mut self.home.component_dialog
        };
        if *current == kind && (kind.is_none() || window.has_active_dialog(cx)) {
            return;
        }
        let previous = current.take();
        *current = kind;
        if previous.is_some() && window.has_active_dialog(cx) {
            // Nested confirmations/details belong to the current modal owner.
            // Popping only the top leaves the old owner rendering an empty Dialog.
            window.close_all_dialogs(cx);
            if !registration_window {
                self.focus.focus(window, cx);
            }
        }
        let owner = cx.entity();
        match kind {
            Some(5) => window.open_alert_dialog(cx, move |alert, _, cx| {
                owner.update(cx, |this, cx| this.configure_app_delete_dialog(alert, cx))
            }),
            Some(2) => window.open_alert_dialog(cx, move |alert, _, cx| {
                owner.update(cx, |this, cx| {
                    let Modal::DeleteConfirm { id, ref name } = this.modal else {
                        return alert;
                    };
                    let confirm = cx.entity();
                    let cancel = confirm.clone();
                    alert
                        .title("删除连接")
                        .description(format!("确定删除“{name}”吗？"))
                        .confirm()
                        .button_props(
                            gpui_component::dialog::DialogButtonProps::default()
                                .show_cancel(true)
                                .ok_text("删除")
                                .cancel_text("取消")
                                .ok_variant(gpui_component::button::ButtonVariant::Danger),
                        )
                        .on_ok(move |_, _, cx| {
                            confirm.update(cx, |this, cx| this.confirm_delete(id, cx));
                            true
                        })
                        .on_cancel(move |_, _, cx| {
                            cancel.update(cx, |this, cx| this.close_modal(cx));
                            true
                        })
                        .on_close(cx.listener(|this, _, _, cx| this.close_modal(cx)))
                })
            }),
            Some(_) => window.open_dialog(cx, move |dialog, window, cx| {
                owner.update(cx, |this, cx| {
                    this.configure_standard_dialog(dialog, window, cx)
                })
            }),
            None => {}
        }
        if kind == Some(1) {
            let input = if self.editing.is_some() {
                &self.name_input
            } else {
                &self.server_input
            };
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }
}
