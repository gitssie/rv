//! Shared compositions; individual controls keep GPUI Component defaults.
use crate::{theme, typography};
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    Selectable as _, Sizable as _, StyledExt as _, ThemeStyled, WindowExt,
    button::{Button, ButtonVariants},
    dialog::Dialog,
    h_flex,
    notification::{Notification, NotificationDelivery},
    v_flex,
};

/// One transient feedback slot per window owner, including inactive windows.
/// Retain the returned task so replacing feedback cancels its previous deadline.
pub(crate) fn notify<T: 'static>(
    note: Notification,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Task<()> {
    window.defer(cx, move |window, cx| {
        window.push_notification(
            note.id::<T>()
                .placement(Anchor::BottomRight)
                .delivery(NotificationDelivery::InApp)
                .autohide(true),
            cx,
        );
    });
    cx.spawn_in(window, async move |this, cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(3))
            .await;
        let _ = this.update_in(cx, |_, window, cx| {
            window.remove_notification::<T>(cx);
        });
    })
}

/// A tool surface has the same padding in its menu and operation pages.
pub(crate) fn tool_panel(cx: &App) -> Div {
    tool_surface(cx).p(theme::tool_panel_padding()).gap_2()
}

pub(crate) fn tool_surface(cx: &App) -> Div {
    tool_section().popover_style(cx).text_sm()
}

/// Content groups share the panel edge; only the outer surface adds padding.
pub(crate) fn tool_section() -> Div {
    v_flex().w_full().min_w_0().gap_2()
}

/// Use the same centered baseline and spacing for every tool action row.
pub(crate) fn tool_actions() -> Div {
    h_flex().w_full().min_w_0().items_center().gap_2()
}

pub(crate) fn icon_button(
    id: &'static str,
    icon: impl Into<gpui_component::Icon>,
    label: impl Into<SharedString>,
) -> Button {
    Button::new(id)
        .debug_selector(move || id.into())
        .ghost()
        .icon(icon.into())
        .accessibility_label(label)
}

/// Toggle icons share the same green as successful clipboard feedback.
pub(crate) fn toggle_icon_button(
    id: &'static str,
    icon: impl Into<gpui_component::Icon>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
) -> Button {
    icon_button(id, icon, label)
        .selected(active)
        .when(active, |button| button.custom(theme::active_icon_variant(cx)))
}

/// Standard field typography/spacing comes from the library, not per-page label widths.
pub(crate) fn field(label: &'static str, control: impl IntoElement, _cx: &App) -> Stateful<Div> {
    // Standalone Field uses an internal default ID. Give each composition a scope.
    div().id(label).w_full().child(
        gpui_component::form::Field::new()
            .label(label)
            .child(control),
    )
}

/// The standard Alert keeps its layout while only the loading icon rotates.
pub(crate) fn loading(
    id: &'static str,
    title: impl Into<SharedString>,
    message: SharedString,
    _cx: &App,
) -> Stateful<Div> {
    let message = if message.is_empty() {
        title.into()
    } else {
        message
    };
    v_flex().id(id).debug_selector(move || id.into()).child(
        gpui_component::alert::Alert::info("loading-status", message).with_animation(
            "loading-icon",
            Animation::new(std::time::Duration::from_millis(800))
                .repeat()
                .with_easing(ease_in_out),
            |alert, delta| {
                alert.icon(
                    gpui_component::Icon::new(gpui_component::IconName::Loader)
                        .transform(Transformation::rotate(percentage(delta))),
                )
            },
        ),
    )
}

/// Compact confirmations that continue as a task panel share one placement policy.
pub(crate) fn compact_dialog(dialog: Dialog, window: &Window, content_height: f32) -> Dialog {
    dialog
        .width(px(320.).min(window.viewport_size().width - px(32.)))
        .margin_top(((window.viewport_size().height - px(content_height)) / 2.).max(px(40.)))
}

pub(crate) fn empty_state(message: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .child(typography::caption(message, cx))
}

pub(crate) fn empty_icon(cx: &App) -> Div {
    div().flex_1().flex().items_center().justify_center().child(
        gpui_component::Icon::new(gpui_component::IconName::Inbox)
            .large()
            .text_color(theme::muted(cx)),
    )
}

pub(crate) const RV_HANDOFF_DESCRIPTION: &str = "读取手机最新备份，交由 RV 管理。";
pub(crate) const PHONE_HANDOFF_DESCRIPTION: &str = "将最新备份交回手机，RV 任务保持停止。";

pub(crate) struct ExecutionHandoffPrompt {
    pub title: &'static str,
    pub description: &'static str,
    pub icon: crate::assets::FunctionIcon,
    pub device: String,
    pub backup: String,
    pub activate_on_phone: bool,
    pub reset_active_on_rv: bool,
    pub activation_submitted: bool,
}

/// Shared compact confirmation; the handoff pipeline validates safety conditions.
pub(crate) fn confirm_execution_handoff(
    prompt: ExecutionHandoffPrompt,
    window: &mut Window,
    cx: &mut App,
    on_confirm: impl Fn(bool, bool, bool, &mut Window, &mut App) + 'static,
) {
    use gpui_component::{
        Icon, IconName,
        dialog::{Cancel, Confirm, DialogFooter},
    };
    let activate = std::rc::Rc::new(std::cell::Cell::new(prompt.activate_on_phone));
    let discard = std::rc::Rc::new(std::cell::Cell::new(true));
    let reset = std::rc::Rc::new(std::cell::Cell::new(prompt.reset_active_on_rv));
    let on_confirm = std::rc::Rc::new(on_confirm);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let confirm = on_confirm.clone();
        let selected = activate.clone();
        let checkbox = activate.clone();
        let discarded = discard.clone();
        let discard_checkbox = discard.clone();
        let reset_selected = reset.clone();
        let reset_checkbox = reset.clone();
        let content = v_flex()
            .gap_3()
            .text_sm()
            .font_normal()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(crate::assets::FunctionIcon::Smartphone)
                            .text_color(theme::accent(cx)),
                    )
                    .child(typography::label(prompt.device.clone(), cx)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(IconName::File).text_color(theme::muted(cx)))
                    .child(typography::caption(prompt.backup.clone(), cx)),
            )
            .child(gpui_component::alert::Alert::info("handoff-description", prompt.description))
            .when(prompt.reset_active_on_rv, |content| content
                .child(gpui_component::checkbox::Checkbox::new("handoff-backup-reset")
                    .debug_selector(|| "handoff-backup-reset".into())
                    .label("当前环境先备份并重置")
                    .text_sm()
                    .font_normal()
                    .checked(reset.get())
                    .on_click(move |checked, window, _| {
                        reset_checkbox.set(*checked);
                        window.refresh();
                    })))
            .when(prompt.activate_on_phone, |content| content
                .child(gpui_component::checkbox::Checkbox::new("handoff-activate")
                    .debug_selector(|| "handoff-activate".into())
                    .label("交接后恢复为当前环境")
                    .text_sm()
                    .font_normal()
                    .checked(activate.get())
                    .on_click(move |checked, window, _| {
                        checkbox.set(*checked);
                        window.refresh();
                    }))
                .when(activate.get() && !prompt.activation_submitted, |content| content.child(
                    gpui_component::checkbox::Checkbox::new("handoff-discard-unbacked")
                        .debug_selector(|| "handoff-discard-unbacked".into())
                        .label("丢弃未备份的当前环境")
                        .text_sm()
                        .font_normal()
                        .checked(discard.get())
                        .on_click(move |checked, window, _| {
                            discard_checkbox.set(*checked);
                            window.refresh();
                        })))
                .when(prompt.activation_submitted, |content| content.child(
                    gpui_component::alert::Alert::warning("handoff-activate-info",
                        "恢复已提交；取消勾选不会撤销原恢复。"))));
        alert
            .title(prompt.title)
            .icon(Icon::new(prompt.icon.clone()).text_color(theme::accent(cx)))
            .child(content)
            .on_ok(move |_, window, cx| {
                confirm(selected.get(), selected.get() && discarded.get(), reset_selected.get(), window, cx);
                true
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("handoff-cancel")
                            .label("取消")
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(Cancel), cx)),
                    )
                    .child(
                        Button::new("handoff-confirm")
                            .primary()
                            .icon(prompt.icon.clone())
                            .label(prompt.title)
                            .debug_selector(|| "handoff-confirm".into())
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(Confirm { secondary: false }), cx)
                            }),
                    ),
            )
    });
}
