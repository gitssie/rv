use super::*;
use crate::{assets::FunctionIcon, theme};
use gpui::prelude::FluentBuilder;
use gpui_component::{
    Disableable, Icon, IconName, Selectable, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::Input,
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
    scroll::ScrollableElement,
    tooltip::Tooltip,
    v_flex,
};

impl AddressBookApp {
    pub(in crate::app) fn render_home(
        &mut self,
        available: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = f32::from(available).max(1.);
        let compact_list = self.view_mode == super::super::ViewMode::List;
        let columns = ((width + 12.) / 272.).floor().clamp(1., 4.);
        let card_width = if self.view_mode == super::super::ViewMode::List {
            available
        } else {
            px(((width - (columns - 1.) * 12.) / columns).max(1.))
        };
        let columns = if self.view_mode == super::super::ViewMode::List {
            1
        } else {
            columns as usize
        };
        let rows = self.home.apps.len().div_ceil(columns);
        if self.home.card_columns != columns || self.home.card_list_mode != compact_list {
            self.home.card_list.reset(rows);
            self.home.card_columns = columns;
            self.home.card_list_mode = compact_list;
        } else {
            let previous = self.home.card_list.item_count();
            if rows != previous {
                self.home.card_list.reset(rows);
            }
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search).prefix(Icon::new(IconName::Search))),
                    )
                    .child(
                        Button::new("home-sync-phone")
                            .outline()
                            .icon(FunctionIcon::Smartphone)
                            .disabled(self.selected.is_none() || self.credential_busy)
                            .tooltip("手机备份")
                            .accessibility_label("手机备份")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(id) = this.selected {
                                    this.show_phone_backups(id, None, window, cx);
                                }
                            })),
                    ),
            )
            .child(self.render_app_filters(cx))
            .when_some(self.home.error.clone(), |el, error| {
                el.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            gpui_component::alert::Alert::error("home-load-error", error).flex_1(),
                        )
                        .child(
                            Button::new("home-retry")
                                .ghost()
                                .label("重试")
                                .on_click(cx.listener(|this, _, _, cx| this.reload_home(cx))),
                        ),
                )
            })
            .child(if self.home.apps.is_empty() {
                v_flex()
                    .id("app-empty-state")
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(if self.home.loading {
                        gpui_component::spinner::Spinner::new().into_any_element()
                    } else {
                        Icon::new(IconName::Inbox)
                            .text_color(theme::muted(cx))
                            .into_any_element()
                    })
                    .into_any_element()
            } else {
                // Cache complete row heights once; only visible rows are painted on scroll.
                // Rows may differ in height (product preview, backup source).
                div()
                    .id("app-grid")
                    .role(Role::Group)
                    .aria_label("账号卡片列表")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mr(-rems(0.75))
                    .overflow_hidden()
                    .child(
                        div().size_full().pr_3().child(
                            list(
                                self.home.card_list.clone(),
                                cx.processor(move |this, row: usize, _, cx| {
                                    let start = row * columns;
                                    h_flex()
                                        .w_full()
                                        .items_stretch()
                                        .gap_3()
                                        .pb_3()
                                        .when(compact_list, |row| row.pb_1())
                                        .children(
                                            this.home.apps.iter().skip(start).take(columns).map(
                                                |app| this.render_app_card(app, card_width, cx),
                                            ),
                                        )
                                        .into_any_element()
                                }),
                            )
                            .size_full()
                            .min_h_0(),
                        ),
                    )
                    .vertical_scrollbar(&self.home.card_list)
                    .into_any_element()
            })
            .into_any_element()
    }
    fn render_app_filters(&self, cx: &mut Context<Self>) -> AnyElement {
        let tags = self.home.available_tags.clone();
        let tag_label = self.home.tag.clone().unwrap_or("标签".into());
        h_flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .children(
                [
                    ("全部", AppFilter::All),
                    ("收藏", AppFilter::Favorites),
                    ("最近使用", AppFilter::Recent),
                    ("归档", AppFilter::Archived),
                    ("RV 控制", AppFilter::Rv),
                    ("手机控制", AppFilter::Phone),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (name, filter))| {
                    Button::new(SharedString::from(format!("app-filter-{i}")))
                        .debug_selector(move || format!("app-filter-{i}"))
                        .ghost()
                        .icon(match filter {
                            AppFilter::All => FunctionIcon::All,
                            AppFilter::Favorites => FunctionIcon::Favorite,
                            AppFilter::Recent => FunctionIcon::Recent,
                            AppFilter::Archived => FunctionIcon::Archive,
                            AppFilter::Rv => FunctionIcon::Monitor,
                            AppFilter::Phone => FunctionIcon::Smartphone,
                        })
                        .accessibility_label(name)
                        .tooltip(name)
                        .when(
                            !matches!(filter, AppFilter::Rv | AppFilter::Phone),
                            |button| button.child(div().text_xs().child(name)),
                        )
                        .selected(
                            std::mem::discriminant(&self.home.filter)
                                == std::mem::discriminant(&filter),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.home.filter = filter;
                            this.reload_home(cx);
                        }))
                }),
            )
            .child(
                Button::new("app-tags")
                    .ghost()
                    .icon(FunctionIcon::Tags)
                    .accessibility_label(tag_label.clone())
                    .child(div().text_xs().child(tag_label))
                    .dropdown_menu({
                        let book = cx.entity();
                        move |menu, _, _| {
                            let reset = book.clone();
                            let mut menu = menu.item(PopupMenuItem::new("全部标签").on_click(
                                move |_, _, cx| {
                                    reset.update(cx, |this, cx| {
                                        this.home.tag = None;
                                        this.reload_home(cx);
                                    })
                                },
                            ));
                            for tag in &tags {
                                let book = book.clone();
                                let tag = tag.clone();
                                menu = menu.item(PopupMenuItem::new(tag.clone()).on_click(
                                    move |_, _, cx| {
                                        book.update(cx, |this, cx| {
                                            this.home.tag = Some(tag.clone());
                                            this.reload_home(cx);
                                        })
                                    },
                                ))
                            }
                            menu
                        }
                    }),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .id("app-result-count")
                    .debug_selector(|| "app-result-count".into())
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(theme::muted(cx))
                    .tooltip({
                        let count = self.home.apps.len();
                        move |window, cx| Tooltip::new(format!("共 {count} 项")).build(window, cx)
                    })
                    .child(if self.home.loading {
                        gpui_component::spinner::Spinner::new()
                            .small()
                            .into_any_element()
                    } else {
                        Icon::new(FunctionIcon::All).small().into_any_element()
                    })
                    .child(self.home.apps.len().to_string()),
            )
            .into_any_element()
    }
    fn render_app_card(
        &self,
        app: &AppInstance,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        #[cfg(test)]
        self.home
            .card_render_count
            .set(self.home.card_render_count.get() + 1);
        let links = self
            .home
            .links
            .get(&app.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let renderer = self.home.plugins.for_bundle(&app.bundle_id);
        let (name, _symbol, _accent, _action) = renderer.identity(app);
        let preview = self.home.previews.get(&app.id);
        let refresh = preview
            .and_then(|row| renderer.preview_refresh_id(row))
            .map(|product_id| {
                let id = app.id.clone();
                let busy = self
                    .home
                    .product_syncs
                    .contains(&(id.clone(), product_id.clone()));
                Button::new(SharedString::from(format!(
                    "card-product-refresh-{}",
                    id.as_str()
                )))
                .ghost()
                .small()
                .icon(FunctionIcon::Refresh)
                .debug_selector({
                    let id = app.id.clone();
                    move || format!("card-product-refresh-{}", id.as_str())
                })
                .accessibility_label("刷新此商品")
                .loading(busy)
                .disabled(self.read_only || busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.refresh_card_product(id.clone(), product_id.clone(), cx);
                }))
                .into_any_element()
            });
        let edit = app.id.clone();
        let favorite = app.id.clone();
        let menu_id = app.id.clone();
        let detail_id = app.id.clone();
        let context = self.home.card_context.get(&app.id);
        let expiry = context.map(|context| context.expiry).unwrap_or_default();
        let token_source = context
            .map(|context| context.token_source)
            .unwrap_or_default();
        let proxy_name = context.and_then(|context| context.proxy_name.clone());
        let sources = self.backup_source_labels(links);
        let backup_details = app.id.clone();
        let pinned = app.pinned;
        let archived = app.archived;
        let menu = Button::new(SharedString::from(format!("app-menu-{}", app.id.as_str())))
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label("账号更多操作")
            .disabled(self.read_only)
            .dropdown_menu({
                let book = cx.entity();
                let pin = menu_id.clone();
                let archive = menu_id.clone();
                move |menu, _, _| {
                    let editor = book.clone();
                    let pin_owner = book.clone();
                    let archive_owner = book.clone();
                    let deleted = book.clone();
                    let delete_id = menu_id.clone();
                    menu.item(PopupMenuItem::new("编辑账号配置…").on_click({
                        let edit = edit.clone();
                        move |_, window, cx| {
                            editor
                                .update(cx, |this, cx| this.open_app_card(edit.clone(), window, cx))
                        }
                    }))
                    .item(
                        PopupMenuItem::new(if pinned { "取消置顶" } else { "置顶" }).on_click({
                            let pin = pin.clone();
                            move |_, _, cx| {
                                pin_owner.update(cx, |this, cx| {
                                    this.change_app(pin.clone(), |a| a.pinned = !a.pinned, cx)
                                })
                            }
                        }),
                    )
                    .item(
                        PopupMenuItem::new(if archived { "取消归档" } else { "归档" }).on_click({
                            let archive = archive.clone();
                            move |_, _, cx| {
                                archive_owner.update(cx, |this, cx| {
                                    this.change_app(
                                        archive.clone(),
                                        |a| a.archived = !a.archived,
                                        cx,
                                    )
                                })
                            }
                        }),
                    )
                    .item(PopupMenuItem::new("删除…").on_click(move |_, _, cx| {
                        deleted.update(cx, |this, cx| this.open_app_delete(delete_id.clone(), cx));
                    }))
                }
            });
        let favorite_control =
            Button::new(SharedString::from(format!("favorite-{}", app.id.as_str())))
                .debug_selector({
                    let id = app.id.clone();
                    move || format!("favorite-{}", id.as_str())
                })
                .ghost()
                .icon(IconName::Star)
                .selected(app.favorite)
                .disabled(self.read_only)
                .tooltip(if app.favorite {
                    "取消收藏"
                } else {
                    "收藏"
                })
                .accessibility_label(if app.favorite {
                    "取消收藏"
                } else {
                    "收藏"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.change_app(favorite.clone(), |a| a.favorite = !a.favorite, cx)
                }));
        let menu_control = div()
            .id(SharedString::from(format!(
                "menu-container-{}",
                app.id.as_str()
            )))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(menu);
        let source_control = div()
            .flex_1()
            .min_w_0()
            .text_xs()
            .text_color(theme::muted(cx))
            .text_ellipsis()
            .whitespace_nowrap()
            .id(SharedString::from(format!(
                "app-backup-source-{}",
                app.id.as_str()
            )))
            .tooltip({
                let detail = sources.join("\n");
                move |window, cx| Tooltip::new(detail.clone()).build(window, cx)
            })
            .child(sources.first().cloned().unwrap_or_default());
        let backup_info = if links.is_empty() {
            None
        } else {
            let owner = cx.entity();
            Some(
                Popover::new(SharedString::from(format!(
                    "backup-info-popover-{}",
                    app.id.as_str()
                )))
                .trigger(
                    Button::new(SharedString::from(format!(
                        "app-backup-info-{}",
                        app.id.as_str()
                    )))
                    .debug_selector({
                        let id = app.id.clone();
                        move || format!("app-backup-info-{}", id.as_str())
                    })
                    .ghost()
                    .small()
                    .icon(IconName::Info)
                    .accessibility_label("手机备份详情"),
                )
                .content(move |_, window, cx| {
                    owner.update(cx, |this, cx| {
                        v_flex()
                            .id("backup-info-scroll")
                            .w(px((f32::from(window.viewport_size().width) - 48.).min(440.)))
                            .max_h(px(
                                (f32::from(window.viewport_size().height) - 64.).max(100.)
                            ))
                            .overflow_y_scroll()
                            .child(this.render_backup_info(&backup_details, cx))
                    })
                })
                .into_any_element(),
            )
        };
        if self.view_mode == super::super::ViewMode::List {
            let status = h_flex()
                .gap_1()
                .items_center()
                .when(rv_business::strategy(&app.bundle_id).is_some(), |row| {
                    row.child(self.render_execution_indicator(&app.id, cx))
                })
                .child(renderer.details(app, links.len(), expiry, token_source, cx));
            let proxy = self.render_card_proxy(app, proxy_name, cx);
            let identity = h_flex()
                .min_w_0()
                .gap_2()
                .items_center()
                .w(px((f32::from(width) * 0.27).clamp(140., 240.)))
                .flex_shrink_0()
                .child(self.virtual_app_avatar(app))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(renderer.display_title(app)),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme::muted(cx))
                                .child(div().text_ellipsis().whitespace_nowrap().child(name))
                                .when_some(app.tags.first(), |row, tag| {
                                    row.child(
                                        div()
                                            .min_w_0()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(tag.clone()),
                                    )
                                }),
                        )
                        .child(source_control),
                );
            return h_flex()
                .id(ElementId::from(format!("app-card-{}", app.id.as_str())))
                .debug_selector({
                    let id = app.id.clone();
                    move || format!("app-list-row-{}", id.as_str())
                })
                .w(width)
                .min_w_0()
                .min_h(px(68.))
                .gap_3()
                .px_3()
                .py_0p5()
                .items_center()
                .rounded(theme::radius_large(cx))
                .bg(theme::card(cx))
                .border_1()
                .border_color(theme::line(cx))
                .overflow_hidden()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_app_detail(detail_id.clone(), window, cx)
                }))
                .child(identity)
                .child(
                    div()
                        .id(format!("list-product-{}", app.id.as_str()))
                        .debug_selector({
                            let id = app.id.clone();
                            move || format!("list-product-{}", id.as_str())
                        })
                        .flex_1()
                        .min_w_0()
                        .child(renderer.list_preview(preview, refresh, cx)),
                )
                .child(
                    v_flex()
                        .flex_shrink_0()
                        .gap_0()
                        .items_end()
                        .id(format!("list-actions-{}", app.id.as_str()))
                        .debug_selector({
                            let id = app.id.clone();
                            move || format!("list-actions-{}", id.as_str())
                        })
                        .child(
                            h_flex()
                                .gap_0()
                                .items_center()
                                .child(status)
                                .child(favorite_control)
                                .child(menu_control)
                                .children(backup_info.map(|info| {
                                    div()
                                        .id(format!("list-backup-info-{}", app.id.as_str()))
                                        .on_click(|_, _, cx| cx.stop_propagation())
                                        .child(info)
                                })),
                        )
                        .child(proxy),
                )
                .into_any_element();
        }
        let header = h_flex()
            .gap_3()
            .items_center()
            .child(self.virtual_app_avatar(app))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .font_semibold()
                            .text_ellipsis()
                            .child(renderer.display_title(app)),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .text_xs()
                            .text_color(theme::muted(cx))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w_full()
                                    .text_ellipsis()
                                    .child(name.clone()),
                            )
                            .when_some(app.tags.first(), |row, tag| {
                                row.child(
                                    div()
                                        .id(format!("app-card-tags-{}", app.id.as_str()))
                                        .debug_selector({
                                            let id = app.id.clone();
                                            move || format!("app-card-tags-{}", id.as_str())
                                        })
                                        .min_w_0()
                                        .text_ellipsis()
                                        .child(tag.clone()),
                                )
                            }),
                    ),
            );
        let header = header.child(favorite_control).child(menu_control);
        let body = v_flex()
            .id(SharedString::from(format!(
                "app-card-body-{}",
                app.id.as_str()
            )))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_app_detail(detail_id.clone(), window, cx);
            }))
            .flex_1()
            .p_3()
            .gap_2()
            .child(header)
            .child(renderer.card_preview(preview, refresh, cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .min_w_0()
                    .when(rv_business::strategy(&app.bundle_id).is_some(), |row| {
                        row.child(self.render_execution_indicator(&app.id, cx))
                    })
                    .child(renderer.details(app, links.len(), expiry, token_source, cx))
                    .child(div().flex_1())
                    .when(rv_business::strategy(&app.bundle_id).is_some(), |row| {
                        let tooltip = proxy_name
                            .as_ref()
                            .map(|name| format!("关联代理：{name}；在账号配置中修改"))
                            .unwrap_or_else(|| "未关联代理；请在账号配置中选择".into());
                        row.child(
                            h_flex()
                                .id(SharedString::from(format!(
                                    "card-proxy-{}",
                                    app.id.as_str()
                                )))
                                .gap_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme::muted(cx))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tooltip.clone()).build(window, cx)
                                })
                                .child(Icon::new(IconName::Network))
                                .child(
                                    div()
                                        .text_ellipsis()
                                        .child(proxy_name.unwrap_or_else(|| "—".into())),
                                ),
                        )
                    }),
            );
        let footer = h_flex()
            .px_3()
            .py_0p5()
            .gap_2()
            .border_t_1()
            .border_color(theme::line(cx))
            .items_center()
            .child(source_control)
            .children(backup_info);
        v_flex()
            .id(ElementId::from(format!("app-card-{}", app.id.as_str())))
            .w(width)
            .min_w_0()
            .rounded(theme::radius_large(cx))
            .bg(theme::card(cx))
            .border_1()
            .border_color(theme::line(cx))
            .overflow_hidden()
            .child(body)
            .child(footer)
            .into_any_element()
    }
    fn render_card_proxy(&self, app: &AppInstance, name: Option<String>, cx: &App) -> AnyElement {
        if rv_business::strategy(&app.bundle_id).is_none() {
            return div().into_any_element();
        }
        let tooltip = name
            .as_ref()
            .map(|name| format!("关联代理：{name}；在账号配置中修改"))
            .unwrap_or_else(|| "未关联代理；请在账号配置中选择".into());
        h_flex()
            .id(format!("card-proxy-{}", app.id.as_str()))
            .gap_1()
            .items_center()
            .min_w_0()
            .max_w(px(180.))
            .text_xs()
            .text_color(theme::muted(cx))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(Icon::new(IconName::Network))
            .child(
                div()
                    .min_w_0()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(name.unwrap_or_else(|| "—".into())),
            )
            .into_any_element()
    }
}
