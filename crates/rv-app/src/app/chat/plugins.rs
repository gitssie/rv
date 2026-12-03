//! Bundle rendering hooks compose upstream Message/Bubble surfaces and local resources only.
use crate::{assets::FunctionIcon, theme};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    Disableable, Icon, IconName, Sizable as _, StyledExt as _,
    avatar::Avatar,
    badge::Badge,
    button::{Button, ButtonVariants},
    group_box::{GroupBox, GroupBoxVariants},
    h_flex, v_flex,
};
use rv_business::chat::{ChatImage, ContextItem, Conversation, Customer, Message};
use rv_business::chat::{OfferAction, OfferDetails, OfferState};
pub(super) use rv_gpui_chat::selectable_text::selectable_text;
use rv_gpui_chat::{
    bubble::{Bubble, BubbleVariant},
    message::{Message as MessageView, MessageAlignment, MessageContent, MessageFooter},
};
use std::collections::HashMap;
/// Shared geometry for the conversation and notification detail headers.
pub(super) fn detail_header() -> Div {
    crate::ui::tool_actions().px_3().py_1()
}
#[derive(Clone)]
pub(super) struct MessageControls {
    pub enabled: bool,
    pub busy: bool,
    pub counter: Option<Entity<gpui_component::input::InputState>>,
    pub on_shipping: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_submit: std::rc::Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_cancel: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_action: std::rc::Rc<dyn Fn(OfferAction, &mut Window, &mut App)>,
}
pub(super) trait Renderer {
    fn message(
        &self,
        m: &Message,
        conversation: &Conversation,
        avatar: Avatar,
        _controls: Option<MessageControls>,
        cx: &App,
    ) -> AnyElement {
        message(m, conversation, avatar, cx)
    }
    fn context(&self, item: &ContextItem, cx: &App) -> AnyElement {
        context(item, cx)
    }
}
struct Vinted;
impl Renderer for Vinted {
    fn message(
        &self,
        m: &Message,
        conversation: &Conversation,
        avatar: Avatar,
        controls: Option<MessageControls>,
        cx: &App,
    ) -> AnyElement {
        render_message(
            m,
            conversation,
            avatar,
            rv_business::chat::offer_details(m, conversation),
            controls,
            cx,
        )
    }
}
struct Generic;
impl Renderer for Generic {}
pub(super) struct Registry {
    plugins: HashMap<&'static str, Box<dyn Renderer>>,
    fallback: Box<dyn Renderer>,
}
impl Default for Registry {
    fn default() -> Self {
        let mut plugins: HashMap<_, Box<dyn Renderer>> = HashMap::new();
        plugins.insert("lt.manodrabuziai.fr", Box::new(Vinted));
        Self {
            plugins,
            fallback: Box::new(Generic),
        }
    }
}
impl Registry {
    pub fn renderer(&self, bundle: &str) -> &dyn Renderer {
        self.plugins
            .get(bundle)
            .map(|p| p.as_ref())
            .unwrap_or(self.fallback.as_ref())
    }
}
pub(super) fn thumbnail(image: Option<&ChatImage>, size: f32, fit: ObjectFit, cx: &App) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .overflow_hidden()
        .bg(theme::selected(cx))
        .when_some(image, |el, image| {
            if let Some(path) = image.path.clone() {
                el.child(img(path).size_full().object_fit(fit))
            } else if let Some(bytes) = image.bytes.as_ref() {
                el.child(
                    img(std::sync::Arc::new(Image::from_bytes(
                        ImageFormat::Jpeg,
                        bytes.clone(),
                    )))
                    .size_full()
                    .object_fit(fit),
                )
            } else {
                el
            }
        })
}
pub(super) fn avatar(c: &Conversation) -> Avatar {
    let avatar = Avatar::new().name(c.title.clone());
    match c.avatar.as_ref().and_then(|i| i.path.clone()) {
        Some(path) => avatar.src(path),
        None => avatar,
    }
}
fn context(item: &ContextItem, cx: &App) -> AnyElement {
    let text = match &item.price {
        Some(price) => format!("{} · {}", item.title, price),
        None => item.title.clone(),
    };
    h_flex()
        .id(SharedString::from(format!(
            "chat-context-{}",
            item.remote_id
        )))
        .gap_1()
        .items_center()
        .min_w_0()
        .child(Icon::new(FunctionIcon::Products).text_color(theme::muted(cx)))
        .child(
            div()
                .text_xs()
                .text_color(theme::muted(cx))
                .min_w_0()
                .flex_1()
                .child(SharedString::from((text).to_string())),
        )
        .into_any_element()
}
pub(super) fn unread_image(image: AnyElement, count: Option<usize>, dot: bool) -> AnyElement {
    div()
        .relative()
        .flex_shrink_0()
        .child(image)
        .when_some(count.filter(|count| *count > 0), |image, count| {
            image.child(
                div().absolute().top_1().left_1().child(
                    Badge::new()
                        .count(count)
                        .when(dot, |badge| badge.dot())
                        // Badge draws its mark absolutely. This invisible native
                        // caption gives it bounds inside the image's top-left edge.
                        .child(div().text_xs().opacity(0.).child(if count > 99 {
                            "99+".to_owned()
                        } else {
                            count.to_string()
                        })),
                ),
            )
        })
        .into_any_element()
}
pub(super) fn store_image(product: &rv_business::data::BusinessRow) -> Option<AnyElement> {
    product
        .visual
        .image_path
        .clone()
        .map(|path| Avatar::new().src(path).into_any_element())
}
pub(super) fn customer_metadata(customer: &Customer, cx: &App) -> AnyElement {
    h_flex()
        .gap_2()
        .items_center()
        .min_w_0()
        .refine_style(&theme::chat_header_metadata_style(cx))
        .when_some(customer.location.clone(), |row, location| {
            row.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .min_w_0()
                    .child(Icon::new(IconName::Globe).small().flex_shrink_0())
                    .child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(location),
                    ),
            )
        })
        .when_some(customer.last_logged_in_at, |row, last| {
            row.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .flex_shrink_0()
                    .child(Icon::new(FunctionIcon::Recent).small().flex_shrink_0())
                    .child(stamp(last)),
            )
        })
        .into_any_element()
}
pub(super) fn stamp(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}
fn message(m: &Message, conversation: &Conversation, avatar: Avatar, cx: &App) -> AnyElement {
    render_message(m, conversation, avatar, None, None, cx)
}
fn offer_card(
    m: &Message,
    offer: &OfferDetails,
    controls: Option<&MessageControls>,
    cx: &App,
) -> AnyElement {
    let disabled = controls.is_none_or(|c| !c.enabled || c.busy);
    let busy = controls.is_some_and(|c| c.busy);
    let primary_action = if offer.actions.contains(&OfferAction::BuyNow) {
        OfferAction::BuyNow
    } else {
        OfferAction::Accept
    };
    let primary = controls.map(|c| c.on_action.clone());
    let reject = controls.map(|c| c.on_action.clone());
    let counter = controls.map(|c| c.on_action.clone());
    let status_icon = match offer.state {
        OfferState::Pending => Icon::new(FunctionIcon::Recent),
        OfferState::Accepted => Icon::new(IconName::Check),
        OfferState::Rejected => Icon::new(IconName::Close),
        OfferState::Other => Icon::new(IconName::Info),
    };
    GroupBox::new()
        .id(SharedString::from(format!("chat-offer-{}", m.id)))
        .fill()
        .w_full()
        .content_style(
            StyleRefinement::default()
                .p_3()
                .gap_2()
                .bg(theme::offer_card_background(cx))
                .border_1()
                .border_color(theme::offer_card_border(cx)),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme::muted(cx))
                .child(if m.outgoing {
                    "我的出价"
                } else if offer.is_seller_offer {
                    "卖家报价"
                } else {
                    "买家出价"
                }),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(div().text_sm().font_semibold().child(offer.price.clone()))
                .when_some(offer.original_price.clone(), |row, price| {
                    row.child(
                        div()
                            .text_xs()
                            .line_through()
                            .text_color(theme::muted(cx))
                            .child(price),
                    )
                }),
        )
        .when(!offer.status.is_empty(), |card| {
            card.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(if offer.state == OfferState::Accepted {
                        theme::success(cx)
                    } else {
                        theme::muted(cx)
                    })
                    .child(status_icon)
                    .child(offer.status.clone()),
            )
        })
        .when(
            !offer.actions.is_empty() && controls.is_none_or(|c| c.counter.is_none()),
            |card| {
                card.child(
                    v_flex()
                        .gap_2()
                        .border_t_1()
                        .border_color(theme::line(cx))
                        .pt_2()
                        // Checkout is a separate flow; it is never triggered by offer acceptance.
                        .child(
                            Button::new(SharedString::from(format!("offer-primary-{}", m.id)))
                                .primary()
                                .label(match primary_action {
                                    OfferAction::BuyNow => "立即购买",
                                    _ => "接受出价",
                                })
                                .w_full()
                                .loading(busy)
                                .disabled(disabled || primary_action == OfferAction::BuyNow)
                                .on_click(move |_, window, cx| {
                                    if let Some(handler) = &primary {
                                        handler(primary_action, window, cx);
                                    }
                                }),
                        )
                        .when(offer.actions.contains(&OfferAction::Counter), |buttons| {
                            buttons.child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "offer-reject-{}",
                                            m.id
                                        )))
                                        .outline()
                                        .label("驳回")
                                        .flex_1()
                                        .disabled(disabled)
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(handler) = &reject {
                                                    handler(OfferAction::Reject, window, cx);
                                                }
                                            },
                                        ),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "offer-counter-{}",
                                            m.id
                                        )))
                                        .outline()
                                        .label("还价")
                                        .flex_1()
                                        .disabled(disabled)
                                        .on_click(
                                            move |_, window, cx| {
                                                if let Some(handler) = &counter {
                                                    handler(OfferAction::Counter, window, cx);
                                                }
                                            },
                                        ),
                                    ),
                            )
                        }),
                )
            },
        )
        .when_some(
            controls
                .filter(|_| offer.actions.contains(&OfferAction::Counter))
                .and_then(|c| c.counter.clone()),
            |card, input| {
                let submit = controls.unwrap().on_submit.clone();
                let cancel = controls.unwrap().on_cancel.clone();
                let value = input.clone();
                card.child(
                    v_flex()
                        .gap_2()
                        .border_t_1()
                        .border_color(theme::line(cx))
                        .pt_2()
                        .child(
                            gpui_component::form::Field::new()
                                .label("还价金额")
                                .child(gpui_component::input::Input::new(&input)),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "offer-counter-submit-{}",
                                        m.id
                                    )))
                                    .primary()
                                    .label("发送还价")
                                    .flex_1()
                                    .disabled(disabled)
                                    .on_click(
                                        move |_, window, cx| {
                                            submit(value.read(cx).value().to_string(), window, cx)
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "offer-counter-cancel-{}",
                                        m.id
                                    )))
                                    .label("取消")
                                    .disabled(busy)
                                    .on_click(move |_, window, cx| cancel(window, cx)),
                                ),
                        ),
                )
            },
        )
        .into_any_element()
}
fn render_message(
    m: &Message,
    _conversation: &Conversation,
    avatar: Avatar,
    offer: Option<OfferDetails>,
    controls: Option<MessageControls>,
    cx: &App,
) -> AnyElement {
    let main = m
        .translation
        .as_ref()
        .filter(|_| m.outgoing)
        .map(|t| t.original.clone())
        .unwrap_or_else(|| m.body.clone());
    let action = (_conversation.bundle == "lt.manodrabuziai.fr")
        .then(|| rv_business::chat::shipping::action_card(m))
        .flatten();
    let image_only =
        action.is_none() && offer.is_none() && !m.images.is_empty() && main.trim().is_empty();
    let mut content = if let Some(offer) = &offer {
        // A ghost bubble fills the row by default. Constrain the bubble itself
        // so MessageContent can align the entire offer card with its sender.
        Bubble::new()
            .with_variant(BubbleVariant::Ghost)
            .w(px(240.))
            .max_w_full()
            .child(offer_card(m, offer, controls.as_ref(), cx))
    } else if let Some(action) = &action {
        let handler = controls.as_ref().map(|c| c.on_shipping.clone());
        Bubble::new()
            .with_variant(BubbleVariant::Ghost)
            .w(px(320.))
            .max_w_full()
            .child(
                GroupBox::new()
                    .id(SharedString::from(format!("chat-action-{}", m.id)))
                    .fill()
                    .w_full()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(if action.sold {
                                IconName::Check
                            } else {
                                IconName::Info
                            }))
                            .child(div().text_sm().font_semibold().child(action.title.clone())),
                    )
                    .child(selectable_text(
                        SharedString::from(format!("chat-action-body-{}", m.id)),
                        action.body.clone(),
                    ))
                    .when(action.shipping, |card| {
                        card.child(
                            Button::new(SharedString::from(format!("chat-shipping-{}", m.id)))
                                .primary()
                                .label("获取物流 PDF 面单")
                                .accessibility_label("获取物流 PDF 面单")
                                .loading(controls.as_ref().is_some_and(|c| c.busy))
                                .disabled(controls.as_ref().is_none_or(|c| !c.enabled || c.busy))
                                .on_click(move |_, window, cx| {
                                    if let Some(handler) = &handler {
                                        handler(window, cx);
                                    }
                                }),
                        )
                    }),
            )
    } else if image_only {
        Bubble::new()
            .with_variant(BubbleVariant::Ghost)
            .w(px(150.))
            .max_w_full()
    } else {
        Bubble::new()
            .with_variant(if m.outgoing {
                BubbleVariant::Filled
            } else {
                BubbleVariant::Secondary
            })
            .child(selectable_text(
                SharedString::from(format!("chat-message-body-{}", m.id)),
                main,
            ))
    };
    if let Some(translation) = m
        .translation
        .as_ref()
        .filter(|_| offer.is_none() && action.is_none() && !image_only)
    {
        content = content.child(
            h_flex()
                .gap_2()
                .items_start()
                .border_t_1()
                .border_color(theme::line(cx))
                .child(Icon::new(FunctionIcon::Languages))
                .child(div().text_xs().whitespace_normal().child(selectable_text(
                    SharedString::from(format!("chat-message-translation-{}", m.id)),
                    &translation.translated,
                ))),
        );
    }
    for image in &m.images {
        content = content.child(thumbnail(Some(image), 150., ObjectFit::Contain, cx));
    }
    let footer = MessageFooter::new()
        .child(
            div()
                .text_xs()
                .text_color(theme::muted(cx))
                .child(SharedString::from((stamp(m.created_at)).to_string())),
        )
        .when(m.outgoing, |footer| {
            let icon: Icon = match m.status.as_str() {
                "pending" | "submitted" => Icon::new(FunctionIcon::Recent),
                "sending" => Icon::new(IconName::LoaderCircle),
                "failed" | "unknown" => Icon::new(IconName::Info),
                "cancelled" => Icon::new(IconName::Close),
                _ => Icon::new(IconName::Check),
            };
            footer.child(
                div()
                    .id(SharedString::from(format!("message-status-{}", m.id)))
                    .child(icon)
                    .when(matches!(m.status.as_str(), "failed" | "unknown"), |el| {
                        el.text_color(theme::danger(cx))
                    }),
            )
        });
    MessageView::new()
        .id(SharedString::from(format!("chat-message-{}", m.id)))
        .alignment(if m.outgoing {
            MessageAlignment::End
        } else {
            MessageAlignment::Start
        })
        .when(!m.outgoing, |row| row.avatar(avatar))
        .content(MessageContent::new().bubble(content))
        .footer(footer)
        .into_any_element()
}
