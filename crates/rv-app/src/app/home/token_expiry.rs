//! Passive, caption-sized expiry metadata. Tokens never enter UI state or text.
use super::*;
use crate::{assets::FunctionIcon, theme};
use chrono::{DateTime, Local};
use gpui::prelude::FluentBuilder as _;
use gpui_component::{Icon, Sizable, StyledExt, h_flex, tooltip::Tooltip, v_flex};

fn expiry_text(time: Option<i64>, now: i64) -> (String, String, bool) {
    let date = time
        .and_then(|v| DateTime::from_timestamp(v, 0))
        .map(|v| v.with_timezone(&Local));
    let expired = time.is_some_and(|v| v <= now);
    let label = date
        .map(|v| v.format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".into());
    let detail = date
        .map(|v| {
            format!(
                "{}{}",
                v.format("%Y-%m-%d %H:%M:%S %Z"),
                if expired { " · 已过期" } else { "" }
            )
        })
        .unwrap_or_else(|| "未提供过期时间".into());
    (label, detail, expired)
}
pub(super) fn token_indicator(
    id: SharedString,
    expiry: TokenExpirations,
    source: TokenSource,
    show_dates: bool,
    cx: &App,
) -> AnyElement {
    let show_refresh = matches!(source, TokenSource::Rv);
    let now = super::super::unix_now();
    let (access, access_detail, access_expired) = expiry_text(expiry.access, now);
    let (refresh, refresh_detail, refresh_expired) = expiry_text(expiry.refresh, now);
    let icon_color = match expiry.access {
        Some(time) if time > now => theme::success(cx),
        Some(_) => theme::danger(cx),
        None => theme::muted(cx),
    };
    let mut indicator = h_flex()
        .id(id)
        .gap_1()
        .items_center()
        .flex_shrink_0()
        .text_xs()
        .font_normal()
        .tooltip(move |window, cx| {
            let access_detail = access_detail.clone();
            let refresh_detail = refresh_detail.clone();
            Tooltip::element(move |_, _| {
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(Icon::new(FunctionIcon::Key).small())
                            .child(access_detail.clone()),
                    )
                    .when(show_refresh, |row| {
                        row.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(Icon::new(FunctionIcon::Refresh).small())
                                .child(refresh_detail.clone()),
                        )
                    })
            })
            .build(window, cx)
        })
        .child(
            Icon::new(FunctionIcon::Shield)
                .small()
                .text_color(icon_color),
        );
    if show_dates {
        indicator = indicator.child(crate::typography::caption(access, cx).text_color(
            if access_expired {
                theme::danger(cx)
            } else {
                theme::muted(cx)
            },
        ));
        if show_refresh {
            indicator = indicator.child(crate::typography::caption("|", cx)).child(
                crate::typography::caption(refresh, cx).text_color(if refresh_expired {
                    theme::danger(cx)
                } else {
                    theme::muted(cx)
                }),
            );
        }
    }
    indicator.into_any_element()
}
impl AddressBookApp {
    pub(in crate::app) fn render_shop_token_expirations(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        token_indicator(
            "shop-token-expirations".into(),
            self.home.token_expirations,
            self.home
                .editing
                .as_ref()
                .and_then(|app| self.home.card_context.get(&app.id))
                .map(|context| context.token_source)
                .unwrap_or_default(),
            true,
            cx,
        )
    }
}
