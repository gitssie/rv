//! RV theme policy. Component defaults own control appearance and interaction states.
use gpui::{App, Background, Hsla, Pixels, StyleRefinement, Styled, Window, hsla, linear_color_stop, linear_gradient, px, rems, rgb};
use gpui_component::{ActiveTheme as _, Colorize as _, Theme, ThemeMode};
use rv_core::ThemePref;

// text_sm is 0.875rem; text_xs is 0.75rem. Set this once for every Root.
const BODY_FONT_PX: f32 = 13.;
const UI_REM_PX: f32 = BODY_FONT_PX / 0.875;

pub fn surface(cx: &App) -> Hsla {
    cx.theme().background
}
pub fn table_header_surface(cx: &App) -> Hsla {
    *cx.theme().tokens.table_head
}
pub fn table_row_surface(striped: bool, cx: &App) -> Hsla {
    if striped { *cx.theme().tokens.table_even } else { cx.theme().background }
}
pub fn card(cx: &App) -> Hsla {
    cx.theme().popover
}
// Registration cards reuse the component palette in both appearance modes.
pub fn registration_stage_surface(active: bool, completed: bool, cx: &App) -> Hsla {
    // Neutral RV surfaces; reserve the primary tint for the current/selected card.
    let base = cx.theme().background.mix(cx.theme().foreground, if is_dark(cx) { 0.97 } else { 0.99 });
    if completed { base.mix(cx.theme().success, 0.96) }
    else if active { base.mix(cx.theme().primary, if is_dark(cx) { 0.94 } else { 0.96 }) }
    else { base }
}
pub fn registration_badge_surface(cx: &App) -> Hsla {
    if is_dark(cx) { cx.theme().secondary } else { cx.theme().muted_foreground }
}
pub fn registration_stage_border(active: bool, completed: bool, cx: &App) -> Hsla {
    if completed { cx.theme().success.opacity(0.65) }
    else if active { cx.theme().primary } else { cx.theme().border }
}
pub fn registration_stage_pulse_border(border: Hsla, phase: f32) -> Hsla {
    let wave = (1. - (phase * std::f32::consts::TAU).cos()) * 0.5;
    border.opacity(0.45 + wave * 0.55)
}
pub fn chat_header_avatar_size() -> Pixels { px(32.) }
pub fn chat_header_metadata_style(cx: &App) -> StyleRefinement {
    StyleRefinement::default().text_size(rems(0.6875)).text_color(muted(cx))
}
pub fn chat_composer_style(cx: &App) -> StyleRefinement {
    let shadow = if is_dark(cx) {
        cx.theme().foreground.opacity(0.07)
    } else {
        hsla(0., 0., 0., 0.11)
    };
    StyleRefinement::default().bg(card(cx)).rounded(radius_large(cx) * 2.).border(px(1.5))
        .shadow(vec![gpui::BoxShadow {
            color: shadow,
            offset: gpui::point(px(0.), px(2.)),
            blur_radius: px(10.),
            spread_radius: px(0.),
            inset: false,
        }])
}
pub fn offer_card_background(cx: &App) -> Background {
    let surface = cx.theme().popover;
    let foreground = cx.theme().foreground;
    let (top, bottom) = if is_dark(cx) {
        (surface.mix(foreground, 0.90), surface.mix(foreground, 0.97))
    } else {
        (surface, surface.mix(foreground, 0.97))
    };
    linear_gradient(180., linear_color_stop(top, 0.), linear_color_stop(bottom, 1.))
}
pub fn offer_card_border(cx: &App) -> Hsla {
    cx.theme().border.opacity(0.5)
}
pub fn ink(cx: &App) -> Hsla {
    cx.theme().foreground
}
pub fn muted(cx: &App) -> Hsla {
    cx.theme().muted_foreground
}
pub fn line(cx: &App) -> Hsla {
    cx.theme().border
}
pub fn sidebar(cx: &App) -> Hsla {
    cx.theme().sidebar
}
pub fn selected(cx: &App) -> Hsla {
    cx.theme().list_active
}
pub fn hover(cx: &App) -> Hsla {
    cx.theme().list_hover
}
pub fn accent(cx: &App) -> Hsla {
    cx.theme().primary
}
pub fn backup_phone_chart(cx: &App) -> Hsla { cx.theme().muted_foreground }
pub fn backup_rv_chart(cx: &App) -> Hsla { cx.theme().primary }
pub fn success(cx: &App) -> Hsla {
    cx.theme().success
}
/// Shared selected toolbar foreground; Button still owns disabled/focus behavior.
pub fn active_icon_variant(cx: &App) -> gpui_component::button::ButtonCustomVariant {
    gpui_component::button::ButtonCustomVariant::new(cx)
        .foreground(success(cx))
        .active(cx.theme().secondary)
}
pub fn danger(cx: &App) -> Hsla {
    cx.theme().danger
}
pub fn warning(cx: &App) -> Hsla {
    cx.theme().warning
}
pub fn radius(cx: &App) -> Pixels {
    cx.theme().radius
}
pub fn radius_small(cx: &App) -> Pixels {
    cx.theme().radius / 2.
}
pub fn radius_large(cx: &App) -> Pixels {
    cx.theme().radius_lg
}
pub fn is_dark(cx: &App) -> bool {
    cx.theme().mode.is_dark()
}
pub fn row_background(selected: bool, index: usize, cx: &App) -> Hsla {
    if selected {
        cx.theme().list_active
    } else if index % 2 == 1 {
        cx.theme().list_even
    } else {
        cx.theme().colors.list
    }
}

// The remote framebuffer alone keeps a neutral dark surround in either theme.
pub fn desktop() -> Hsla {
    rgb(0x111418).into()
}
pub fn scrim() -> Hsla {
    hsla(0., 0., 0., 0.55)
}
pub fn tool_panel_padding() -> Pixels {
    px(8.)
}
pub fn control_window_size() -> gpui::Size<Pixels> {
    gpui::size(px(640.), px(800.))
}
pub fn sidebar_width() -> Pixels {
    px(244.)
}
pub fn toolbar_height() -> Pixels {
    px(40.)
}

pub fn apply(pref: ThemePref, window: &mut Window, cx: &mut App) {
    let mode = match pref {
        ThemePref::System => ThemeMode::from(window.appearance()),
        ThemePref::Light => ThemeMode::Light,
        ThemePref::Dark => ThemeMode::Dark,
    };
    // Reapply the complete library palette; never leave a prior mode's overrides behind.
    Theme::change(mode, Some(window), cx);
    configure(Theme::global_mut(cx));
    Theme::sync_base(cx);
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, _| window.refresh());
    }
}

fn configure(theme: &mut Theme) {
    theme.font_size = px(UI_REM_PX);
    theme.mono_font_size = px(12.);
    // Keep native controls and resolved tokens on the same RV palette.
    theme.list.active_highlight = false;
    let palette = &mut theme.colors;
    palette.primary = rgb(0x3389f5).into();
    palette.primary_foreground = rgb(0xffffff).into();
    palette.primary_hover = rgb(0x4598ff).into();
    palette.primary_active = rgb(0x2273d5).into();
    palette.ring = palette.primary;
    palette.button_primary = palette.primary;
    palette.button_primary_foreground = palette.primary_foreground;
    palette.button_primary_hover = palette.primary_hover;
    palette.button_primary_active = palette.primary_active;
    palette.list_active = palette.accent;
    palette.list_active_border = palette.border;
    let tokens = &mut theme.tokens;
    tokens.list_active.background = palette.list_active.into();
    tokens.list_active_border = palette.list_active_border.into();
    tokens.primary = palette.primary.into();
    tokens.primary_foreground = palette.primary_foreground.into();
    tokens.primary_hover = palette.primary_hover.into();
    tokens.primary_active = palette.primary_active.into();
    tokens.ring = palette.ring.into();
    tokens.button_primary = palette.button_primary.into();
    tokens.button_primary_foreground = palette.button_primary_foreground.into();
    tokens.button_primary_hover = palette.button_primary_hover.into();
    tokens.button_primary_active = palette.button_primary_active.into();
}

#[cfg(test)]
mod tests {
    use super::{UI_REM_PX, configure};
    use gpui::{Hsla, px};
    use gpui_component::{Theme, ThemeMode};

    #[test]
    fn rv_theme_keeps_resolved_colors_and_component_density_in_sync() {
        let mut theme = Theme::default();
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Light] {
            theme.mode = mode;
            let config = if mode.is_dark() {
                theme.dark_theme.clone()
            } else {
                theme.light_theme.clone()
            };
            theme.apply_config(&config);
            let background = theme.background;
            let radius = theme.radius;
            let family = theme.font_family.clone();
            configure(&mut theme);
            assert!(!theme.list.active_highlight);
            assert_eq!(theme.list_active, theme.accent);
            assert_eq!(theme.tokens.list_active.background, gpui::Background::from(theme.list_active));
            assert_eq!(Hsla::from(theme.tokens.list_active_border), theme.list_active_border);
            assert_eq!(theme.font_size, px(UI_REM_PX));
            assert_eq!(theme.mono_font_size, px(12.));
            assert_eq!(theme.background, background);
            assert_eq!(theme.radius, radius);
            assert_eq!(theme.font_family, family);
            assert_eq!(Hsla::from(theme.tokens.background), theme.background);
            assert_eq!(Hsla::from(theme.tokens.primary), theme.primary);
            assert_eq!(
                Hsla::from(theme.tokens.primary_foreground),
                theme.primary_foreground
            );
            assert_eq!(
                Hsla::from(theme.tokens.button_primary),
                theme.button_primary
            );
            assert_eq!(
                Hsla::from(theme.tokens.button_primary_hover),
                theme.button_primary_hover
            );
            assert_eq!(
                Hsla::from(theme.tokens.button_primary_active),
                theme.button_primary_active
            );
            assert_eq!(Hsla::from(theme.tokens.ring), theme.ring);
            assert_eq!(theme.button_primary_foreground, theme.primary_foreground);
        }
    }
}
