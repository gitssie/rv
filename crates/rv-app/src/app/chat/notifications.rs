//! Local notification selection and read-only rendering. No HTTP or read receipts.
use super::*;
use crate::theme;
use gpui::prelude::FluentBuilder as _;
use gpui_component::{badge::Badge, h_flex, list::ListItem, spinner::Spinner, v_flex};
use rv_business::notifications::Notification;

impl ChatState {
    pub(super) fn visible_notifications(&self) -> impl Iterator<Item = &Notification> {
        self.notifications
            .iter()
            .filter(|n| Some(&n.app_id) == self.account.as_ref())
    }
    pub(super) fn selected_notification(&self) -> Option<&Notification> {
        let remembered = self
            .account
            .as_ref()
            .and_then(|id| self.remembered_notifications.get(id));
        self.visible_notifications()
            .find(|n| Some(&n.remote_id) == remembered)
            .or_else(|| self.visible_notifications().next())
    }
    pub(super) fn notification_unread(&self, app: &AppId) -> Option<usize> {
        self.accounts
            .iter()
            .find(|account| account.id == *app)
            .and_then(|account| account.notification_unread)
    }
}
impl AddressBookApp {
    pub(super) fn switch_message_section(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chat.notifications_open = index == 1;
        if !self.chat.notifications_open && self.chat.selected.is_none() {
            if let Some(id) = self
                .chat
                .account
                .as_ref()
                .and_then(|app| self.chat.remembered.get(app))
                .filter(|id| self.chat.conversations.iter().any(|c| c.id == **id))
                .cloned()
            {
                let body = draft(self.book.paths(), &id).unwrap_or_default();
                self.chat.selected = Some(id);
                self.chat
                    .composer
                    .update(cx, |state, cx| state.set_value(body, window, cx));
                self.reload_chat_thread(cx);
            }
        }
        cx.notify();
    }
    pub(super) fn render_notification_list(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .id("chat-notifications")
            .p_2()
            .debug_selector(|| "chat-notifications".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .when(self.chat.visible_notifications().next().is_none(), |el| {
                el.flex()
                    .items_center()
                    .justify_center()
                    .child(if self.chat.loading {
                        Spinner::new().into_any_element()
                    } else {
                        crate::ui::empty_icon(cx).into_any_element()
                    })
            })
            .children(self.chat.visible_notifications().map(|n| {
                let app = n.app_id.clone();
                let remote = n.remote_id.clone();
                ListItem::new(SharedString::from(format!(
                    "notification-{}-{}",
                    app.as_str(),
                    remote
                )))
                .rounded(theme::radius(cx))
                .selected(
                    self.chat
                        .selected_notification()
                        .is_some_and(|selected| selected.remote_id == n.remote_id),
                )
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .text_ellipsis()
                                        .child(SharedString::from((&n.title).to_string())),
                                )
                                .when(n.unread == Some(true), |row| {
                                    row.child(Badge::new().dot().count(1))
                                }),
                        )
                        .when_some(n.detail_body(), |el, body| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::muted(cx))
                                    .text_ellipsis()
                                    .child(SharedString::from(body.to_owned())),
                            )
                        })
                        .when_some(n.created_at, |el, time| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme::muted(cx))
                                    .child(SharedString::from((plugins::stamp(time)).to_string())),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chat
                        .remembered_notifications
                        .insert(app.clone(), remote.clone());
                    cx.notify();
                }))
            }))
            .into_any_element()
    }
    pub(super) fn render_notification_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(n) = self.chat.selected_notification() else {
            return v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .child(crate::ui::empty_icon(cx))
                .into_any_element();
        };
        let account = self.chat.accounts.iter().find(|a| a.id == n.app_id);
        let mut metadata = account.map(|a| a.title.clone()).unwrap_or_default();
        if let Some(time) = n.created_at {
            metadata.push_str(&format!(" · {}", plugins::stamp(time)));
        }
        let selectable = |field: &str, text: &str| {
            plugins::selectable_text(
                SharedString::from(format!(
                    "notification-{}-{}-{field}",
                    n.app_id.as_str(),
                    n.remote_id
                )),
                text,
            )
        };
        let avatar = self.app_avatar(
            account
                .map(|a| a.bundle.as_str())
                .unwrap_or("lt.manodrabuziai.fr"),
        );
        v_flex()
            .id("notification-detail")
            .debug_selector(|| "notification-detail".into())
            .flex_1()
            .min_w_0()
            .size_full()
            .min_h_0()
            .child(
                super::plugins::detail_header()
                    .child(
                        div()
                            .size(theme::chat_header_avatar_size())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(gpui_component::Icon::new(gpui_component::IconName::Bell)),
                    )
                    .child(div().flex_1().min_w_0().text_sm().child("通知")),
            )
            .child(
                v_flex()
                    .id("notification-body")
                    .w_full()
                    .min_w_0()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        h_flex().w_full().px_3().py_2().child(
                            rv_gpui_chat::message::Message::new()
                                .id(SharedString::from(format!(
                                    "notification-message-{}-{}",
                                    n.app_id.as_str(),
                                    n.remote_id
                                )))
                                .alignment(rv_gpui_chat::message::MessageAlignment::Start)
                                .avatar(avatar)
                                .content(
                                    rv_gpui_chat::message::MessageContent::new().bubble(
                                        rv_gpui_chat::bubble::Bubble::new()
                                            .with_variant(
                                                rv_gpui_chat::bubble::BubbleVariant::Secondary,
                                            )
                                            .child(selectable("title", n.detail_title()))
                                            .when_some(n.detail_body(), |bubble, body| {
                                                bubble.child(selectable("body", body))
                                            })
                                            .when_some(n.image_path.clone(), |bubble, path| {
                                                bubble.child(
                                                    img(path)
                                                        .w(px(96.))
                                                        .h(px(96.))
                                                        .object_fit(ObjectFit::Contain),
                                                )
                                            })
                                            .when_some(n.detail_note(), |bubble, note| {
                                                bubble.child(selectable("note", note))
                                            })
                                            .when_some(n.item_id.as_ref(), |bubble, id| {
                                                bubble.child(selectable(
                                                    "item",
                                                    &format!("商品：{id}"),
                                                ))
                                            })
                                            .when_some(n.order_id.as_ref(), |bubble, id| {
                                                bubble.child(selectable(
                                                    "order",
                                                    &format!("订单：{id}"),
                                                ))
                                            })
                                            .when_some(n.link.as_ref(), |bubble, link| {
                                                bubble.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::muted(cx))
                                                        .child(selectable("link", link)),
                                                )
                                            }),
                                    ),
                                )
                                .footer(rv_gpui_chat::message::MessageFooter::new().child(
                                    div().text_xs().text_color(theme::muted(cx)).child(metadata),
                                )),
                        ),
                    ),
            )
            .into_any_element()
    }
}
