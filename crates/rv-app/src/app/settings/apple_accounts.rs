//! Apple ID registry browser backed by SQLite and the standard DataTable.
use super::*;
use chrono::{DateTime, Local};
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable, Sizable, WindowExt,
    alert::Alert,
    button::ButtonVariant,
    description_list::{DescriptionItem, DescriptionList},
    dialog::{Cancel, Confirm, DialogButtonProps, DialogFooter},
    form::Field,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{ContextMenuExt, PopupMenuItem},
    popover::Popover,
    scroll::Scrollbar,
    switch::Switch,
    table::{Column, DataTable, TableDelegate, TableState},
};
use rv_core::workspace::{AppleAccount, AppleAccountStatus, AppleInitStatus, WorkspaceStore};
use std::{cell::Cell, rc::Rc};

// Reserved viewport space; the delegate draws this trailing column outside
// the horizontally scrolling cells. This DataTable version only pins left columns.
const ACTIONS_WIDTH: Pixels = px(36.);

// Defer above data cells, retaining the viewport mask for both hit testing
// and paint. Ordinary `deferred` does not retain the parent's hitbox clip.
struct PinnedCell {
    child: Option<AnyElement>,
    mask: Rc<Cell<Option<ContentMask<Pixels>>>>,
    schedule: bool,
}
impl PinnedCell {
    fn new(child: impl IntoElement) -> Self {
        let mask = Rc::new(Cell::new(None));
        let clipped = Self {
            child: Some(child.into_any_element()),
            mask: mask.clone(),
            schedule: false,
        };
        Self {
            child: Some(clipped.into_any_element()),
            mask,
            schedule: true,
        }
    }
}
impl IntoElement for PinnedCell {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}
impl Element for PinnedCell {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.as_mut().unwrap().request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.schedule {
            let mut mask = window.content_mask();
            // Keep the native horizontal scrollbar above the final visible row.
            mask.bounds.size.height = (mask.bounds.size.height - Scrollbar::width()).max(px(0.));
            self.mask.set(Some(mask));
            let child = self.child.take().unwrap();
            window.defer_draw(child, window.element_offset(), 0, Some(mask));
        } else {
            window.with_content_mask(self.mask.get(), |window| {
                self.child.as_mut().unwrap().prepaint(window, cx);
            });
        }
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.schedule {
            window.with_content_mask(self.mask.get(), |window| {
                self.child.as_mut().unwrap().paint(window, cx);
            });
        }
    }
}

type AppleProfileFields = Vec<(&'static str, String)>;

fn load_apple_account_profile(
    paths: &rv_core::StorePaths,
    apple_id: &str,
) -> Result<AppleProfileFields, String> {
    let result = WorkspaceStore::open(paths).and_then(|store| store.apple_account(apple_id));
    match result {
        Ok(Some(account)) => {
            let profile = &account.params["apple_profile"];
            let name = &profile["name"];
            let email = &profile["email"];
            let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
            let reachable = email["data"]["reachable_emails"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value.as_str())
                        .filter(|value| !value.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            Ok(vec![
                ("Apple ID", account.apple_id.clone()),
                ("名", text(&name["data"]["first_name"])),
                ("中间名", text(&name["data"]["middle_name"])),
                ("姓", text(&name["data"]["last_name"])),
                ("姓名读取时间", timestamp(name["read_at"].as_i64())),
                ("主邮箱", text(&email["data"]["primary_email"])),
                ("可联系邮箱", reachable),
                ("转发邮箱", text(&email["data"]["forwarding_email"])),
                ("邮箱读取时间", timestamp(email["read_at"].as_i64())),
            ])
        }
        Ok(None) => Err("该 Apple ID 的本地记录已不存在，请刷新列表。".to_string()),
        Err(error) => Err(error.to_string()),
    }
}

fn render_apple_account_profile(
    profile: &Result<AppleProfileFields, String>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    v_flex()
        .gap_3()
        .id("apple-account-profile-details")
        .debug_selector(|| "apple-account-profile-details".into())
        .w(px((f32::from(window.viewport_size().width) - 48.).min(420.)))
        .max_h(px(
            (f32::from(window.viewport_size().height) - 64.).max(100.)
        ))
        .overflow_y_scroll()
        .child(crate::typography::label("账户资料", cx))
        .child(match profile {
            Ok(fields) => DescriptionList::horizontal()
                .columns(1)
                .children(fields.iter().map(|(label, value)| {
                    DescriptionItem::new(*label).value(if value.is_empty() {
                        "—".to_string()
                    } else {
                        value.clone()
                    })
                }))
                .into_any_element(),
            Err(error) => {
                Alert::error("apple-account-profile-error", error.clone()).into_any_element()
            }
        })
        .into_any_element()
}

pub(super) struct AppleAccountsView {
    query: Entity<InputState>,
    table: Entity<TableState<AppleAccountsTable>>,
}
pub(super) struct AppleAccountsTable {
    rows: Vec<AppleAccount>,
    columns: Vec<Column>,
    show_passwords: bool,
    paths: rv_core::StorePaths,
    owner: WeakEntity<AddressBookApp>,
    query: String,
    sequence: u64,
    loading: bool,
    has_more: bool,
    error: Option<String>,
    profile_details: Option<(String, Result<AppleProfileFields, String>)>,
}
impl AppleAccountsView {
    pub fn new(
        paths: rv_core::StorePaths,
        window: &mut Window,
        cx: &mut Context<AddressBookApp>,
    ) -> Self {
        let query = cx
            .new(|cx| InputState::new(window, cx).placeholder("搜索账号、设备、状态、参数或备注"));
        let owner = cx.entity().downgrade();
        let table = cx.new(|cx| {
            TableState::new(
                AppleAccountsTable {
                    rows: vec![],
                    show_passwords: false,
                    paths,
                    owner,
                    query: String::new(),
                    sequence: 0,
                    loading: false,
                    has_more: false,
                    error: None,
                    profile_details: None,
                    columns: [
                        ("apple_id", "Apple ID", 250.),
                        ("account_status", "账号状态", 110.),
                        ("password", "当前密码", 150.),
                        ("original_password", "原密码", 150.),
                        ("pending_password", "待用新密码", 150.),
                        ("note", "备注", 220.),
                        ("init_status", "初始化", 110.),
                        ("created_at", "创建时间", 170.),
                        ("updated_at", "更新时间", 170.),
                        ("last_login_at", "最近登录", 170.),
                        ("password_changed_at", "改密时间", 170.),
                        ("params", "参数", 220.),
                        ("verification_code_url", "取码 URL", 300.),
                        ("last_error", "最近错误", 260.),
                    ]
                    .into_iter()
                    .map(|(id, name, width)| {
                        Column::new(id, name)
                            .width(px(width))
                            .movable(false)
                            .when(id == "apple_id", |col| col.fixed_left())
                    })
                    .collect(),
                },
                window,
                cx,
            )
            .col_movable(false)
            .loop_selection(false)
            .cell_selectable(true)
            .row_selectable(false)
            .row_header(false)
        });
        Self { query, table }
    }
}
fn timestamp(value: Option<i64>) -> String {
    value
        .and_then(DateTime::from_timestamp_millis)
        .map(|v| {
            v.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
impl AppleAccountsTable {
    fn fetch_page(&mut self, cx: &mut Context<TableState<Self>>) {
        if self.loading || !self.has_more {
            return;
        }
        self.loading = true;
        let sequence = self.sequence;
        let paths = self.paths.clone();
        let query = self.query.clone();
        let after = self
            .rows
            .last()
            .map(|row| (row.created_at, row.apple_id.clone()));
        let owner = self.owner.clone();
        cx.spawn(async move |table, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    WorkspaceStore::open(&paths)?.query_apple_accounts_page(
                        &query,
                        after.as_ref().map(|(at, id)| (*at, id.as_str())),
                        100,
                    )
                })
                .await;
            let _ = table.update(cx, |table, cx| {
                let delegate = table.delegate_mut();
                if delegate.sequence != sequence {
                    return;
                }
                delegate.loading = false;
                match result {
                    Ok(page) => {
                        delegate.has_more = page.has_more;
                        delegate.rows.extend(page.rows);
                    }
                    Err(error) => {
                        delegate.error = Some(error.to_string());
                        delegate.has_more = false;
                    }
                }
                // Row count is read on render; rebuilding columns here would reset
                // user-resized widths every time another page arrives.
                cx.notify();
                let _ = owner.update(cx, |_, cx| cx.notify());
            });
        })
        .detach();
        cx.notify();
    }

    fn cell_value(&self, row: usize, col: usize) -> Option<String> {
        let account = self.rows.get(row)?;
        Some(match self.columns.get(col)?.key.as_ref() {
            "apple_id" => account.apple_id.clone(),
            "password" => account.password.clone(),
            "original_password" => account.original_password.clone(),
            "pending_password" => account.pending_password.clone().unwrap_or_default(),
            "verification_code_url" => account.verification_code_url.clone().unwrap_or_default(),
            "account_status" => match account.account_status {
                AppleAccountStatus::Unknown => "未确认",
                AppleAccountStatus::Active => "正常",
                AppleAccountStatus::Locked => "已锁定",
                AppleAccountStatus::Disabled => "已停用",
            }
            .into(),
            "init_status" => match account.init_status {
                AppleInitStatus::Pending => "待初始化",
                AppleInitStatus::ChangingPassword => "修改密码中",
                AppleInitStatus::Ready => "已完成",
                AppleInitStatus::Unknown => "待确认",
            }
            .into(),
            "created_at" => timestamp(Some(account.created_at)),
            "updated_at" => timestamp(Some(account.updated_at)),
            "last_login_at" => timestamp(account.last_login_at),
            "password_changed_at" => timestamp(account.password_changed_at),
            "params" => {
                let mut params = account.params.clone();
                if let Some(values) = params.as_object_mut() {
                    values.remove("_password_change_origin");
                }
                params.to_string()
            }
            "note" => account.note.clone(),
            "last_error" => account.last_error_message.clone().unwrap_or_default(),
            _ => return None,
        })
    }
}
impl TableDelegate for AppleAccountsTable {
    fn render_header(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        // Padding reserves space in the viewport, rather than in the scrollable
        // column strip, so both the header and row actions stay at the right edge.
        // Deferred paint keeps oversized fixed cells below the rail. The native
        // scrollbar is drawn above it as an overlay, without a reserved gutter.
        div()
            .id("apple-accounts-header")
            .relative()
            .pr(ACTIONS_WIDTH)
            .child(
                h_flex()
                    .id("apple-accounts-actions-header")
                    .debug_selector(|| "apple-accounts-actions-header".into())
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .w(ACTIONS_WIDTH)
                    .child(PinnedCell::new(
                        h_flex()
                            .size_full()
                            .justify_center()
                            .occlude()
                            .border_l_1()
                            .border_color(crate::theme::line(cx))
                            .bg(crate::theme::table_header_surface(cx)),
                    )),
            )
    }
    fn render_tr(
        &mut self,
        row: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let action = self
            .rows
            .get(row)
            .filter(|account| account.account_status != AppleAccountStatus::Active)
            .map(|account| {
                let account = account.clone();
                let owner = self.owner.clone();
                let read_only = owner.upgrade().is_none_or(|owner| owner.read(cx).read_only);
                Button::new(("delete-apple-account", row))
                    .ghost()
                    .icon(crate::assets::FunctionIcon::Trash)
                    .tooltip("删除 Apple ID")
                    .accessibility_label("删除 Apple ID")
                    .disabled(read_only)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = owner.update(cx, |this, cx| {
                            this.confirm_delete_apple_account(account.clone(), window, cx);
                        });
                    })
            });
        div()
            .id(("apple-account-row", row))
            .relative()
            .pr(ACTIONS_WIDTH)
            .child(
                h_flex()
                    .id(("apple-account-actions", row))
                    .debug_selector(move || format!("apple-account-actions-{row}"))
                    .absolute()
                    .right_0()
                    .top_0()
                    .bottom_0()
                    .w(ACTIONS_WIDTH)
                    .child(PinnedCell::new(
                        h_flex()
                            .size_full()
                            .justify_center()
                            .occlude()
                            .border_l_1()
                            .border_color(crate::theme::line(cx))
                            .bg(crate::theme::table_row_surface(row % 2 != 0, cx))
                            .children(action),
                    )),
            )
    }
    fn loading(&self, _: &App) -> bool {
        self.loading && self.rows.is_empty()
    }
    fn has_more(&self, _: &App) -> bool {
        self.has_more && !self.loading
    }
    fn load_more(&mut self, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        self.fetch_page(cx);
    }
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }
    fn column(&self, index: usize, _: &App) -> Column {
        self.columns[index].clone()
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(account) = self.rows.get(row) else {
            return div().into_any_element();
        };
        let key = self.columns[col].key.clone();
        let owner = self.owner.clone();
        let read_only = owner.upgrade().is_none_or(|owner| owner.read(cx).read_only);
        let editable_account = (key == "note" && !read_only).then(|| account.clone());
        let value = self.cell_value(row, col).unwrap_or_default();
        let password = matches!(
            key.as_ref(),
            "password" | "original_password" | "pending_password"
        );
        let display = if password && !self.show_passwords && !value.is_empty() {
            "••••••••".to_owned()
        } else if key == "note" && value.is_empty() {
            "添加备注".to_owned()
        } else {
            value.clone()
        };
        let content = if key == "apple_id" {
            let id = account.apple_id.clone();
            let requested_id = id.clone();
            let table = cx.entity().downgrade();
            let reader = table.clone();
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .child(
                    Popover::new(SharedString::from(format!(
                        "apple-account-profile-popover-{id}"
                    )))
                    .overlay_closable(true)
                    .trigger(
                        Button::new(("apple-account-profile", row))
                            .debug_selector(move || format!("apple-account-profile-{row}"))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Info)
                            .tooltip("查看已保存的账户资料")
                            .accessibility_label("查看账户资料"),
                    )
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            let _ = table.update(cx, |table, cx| {
                                let delegate = table.delegate_mut();
                                let details =
                                    load_apple_account_profile(&delegate.paths, &requested_id);
                                delegate.profile_details = Some((requested_id.clone(), details));
                                cx.notify();
                            });
                        }
                    })
                    .content(move |_, window, cx| {
                        if let Some(table) = reader.upgrade() {
                            let table = table.read(cx);
                            if let Some((saved_id, details)) = &table.delegate().profile_details
                                && saved_id == &id
                            {
                                return render_apple_account_profile(details, window, cx);
                            }
                        }
                        div().into_any_element()
                    }),
                )
                .child(div().min_w_0().truncate().child(display))
                .into_any_element()
        } else if key == "account_status" {
            let color = match account.account_status {
                AppleAccountStatus::Unknown => crate::theme::muted(cx),
                AppleAccountStatus::Active => crate::theme::success(cx),
                AppleAccountStatus::Locked => crate::theme::warning(cx),
                AppleAccountStatus::Disabled => crate::theme::danger(cx),
            };
            div().text_color(color).child(display).into_any_element()
        } else {
            SharedString::from(display).into_any_element()
        };
        let apple_id = account.apple_id.as_str();
        div()
            .id(SharedString::from(format!(
                "apple-account-cell-{apple_id}-{col}"
            )))
            .debug_selector(move || format!("apple-account-cell-{row}-{col}"))
            .w_full()
            .h_full()
            .text_sm()
            .truncate()
            .when(key == "account_status" || key == "apple_id", |cell| {
                cell.flex().items_center()
            })
            .child(content)
            .when_some(editable_account, |cell, account| {
                cell.cursor_pointer()
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("编辑备注").build(window, cx)
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = owner.update(cx, |this, cx| {
                            this.edit_apple_account_note(account.clone(), window, cx);
                        });
                    })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|table, _, window, cx| table.focus_handle(cx).focus(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |table, _, window, cx| {
                    table.focus_handle(cx).focus(window, cx);
                    table.set_selected_cell(row, col, cx);
                    cx.stop_propagation();
                }),
            )
            .context_menu(move |menu, _, _| {
                let value = value.clone();
                menu.item(PopupMenuItem::new("复制").icon(IconName::Copy).on_click(
                    move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(value.clone())),
                ))
            })
            .into_any_element()
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        crate::ui::empty_state("没有匹配的 Apple ID", cx)
    }
}
impl AddressBookApp {
    fn confirm_delete_apple_account(
        &mut self,
        account: AppleAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || account.account_status == AppleAccountStatus::Active {
            return;
        }
        let owner = cx.entity();
        let error = cx.new(|_| None::<String>);
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let confirm = owner.clone();
            let account = account.clone();
            let failure = error.clone();
            alert
                .title("删除 Apple ID")
                .description(format!("确定删除 {} 的本地账户资料吗？", account.apple_id))
                .confirm()
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .ok_text("删除")
                        .cancel_text("取消")
                        .ok_variant(ButtonVariant::Danger),
                )
                .when_some(error.read(cx).clone(), |alert, error| {
                    alert.child(Alert::error("apple-account-delete-error", error))
                })
                .on_ok(move |_, _, cx| {
                    confirm.update(cx, |this, cx| {
                        if this.read_only {
                            return false;
                        }
                        let result = WorkspaceStore::open(this.book.paths())
                            .and_then(|mut store| store.delete_apple_account(&account));
                        this.finish_apple_account_write(result, &failure, cx)
                    })
                })
        });
    }

    fn edit_apple_account_note(
        &mut self,
        account: AppleAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let note = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        note.update(cx, |state, cx| {
            state.set_value(account.note.clone(), window, cx)
        });
        let focus = note.clone();
        let error = cx.new(|_| None::<String>);
        let owner = cx.entity();
        window.open_dialog(cx, move |dialog, _, cx| {
            let confirm = owner.clone();
            let account = account.clone();
            let input = note.clone();
            let failure = error.clone();
            dialog
                .title("编辑备注")
                .child(crate::typography::caption(account.apple_id.clone(), cx))
                .child(Field::new().label("备注").child(Textarea::new(&note)))
                .when_some(error.read(cx).clone(), |dialog, error| {
                    dialog.child(Alert::error("apple-account-note-error", error))
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("apple-account-note-cancel")
                                .debug_selector(|| "apple-account-note-cancel".into())
                                .label("取消")
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(Cancel), cx)
                                }),
                        )
                        .child(
                            Button::new("apple-account-note-save")
                                .debug_selector(|| "apple-account-note-save".into())
                                .primary()
                                .label("保存")
                                .on_click(|_, window, cx| {
                                    window
                                        .dispatch_action(Box::new(Confirm { secondary: false }), cx)
                                }),
                        ),
                )
                .on_ok(move |_, _, cx| {
                    let value = input.read(cx).value().to_string();
                    confirm.update(cx, |this, cx| {
                        if this.read_only {
                            return false;
                        }
                        let result =
                            WorkspaceStore::open(this.book.paths()).and_then(|mut store| {
                                store.update_apple_account_note(&account, &value)
                            });
                        this.finish_apple_account_write(result, &failure, cx)
                    })
                })
        });
        focus.update(cx, |state, cx| state.focus(window, cx));
    }

    fn finish_apple_account_write(
        &mut self,
        result: Result<(), rv_core::StoreError>,
        error: &Entity<Option<String>>,
        cx: &mut Context<Self>,
    ) -> bool {
        match result {
            Ok(()) => {
                self.load_apple_accounts(cx);
                true
            }
            Err(failure) => {
                error.update(cx, |error, cx| {
                    *error = Some(failure.to_string());
                    cx.notify();
                });
                cx.notify();
                false
            }
        }
    }

    fn copy_apple_account_cell(&self, cx: &mut Context<Self>) {
        let table = self.settings.apple_accounts.table.read(cx);
        if let Some((row, col)) = table.selected_cell()
            && let Some(value) = table.delegate().cell_value(row, col)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(value));
        }
    }
    pub(super) fn subscribe_apple_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.subscribe_in(
            &self.settings.apple_accounts.query,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.load_apple_accounts(cx);
                }
            },
        ));
    }
    pub(super) fn load_apple_accounts(&mut self, cx: &mut Context<Self>) {
        let view = &self.settings.apple_accounts;
        let query = view.query.read(cx).value().to_string();
        view.table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.sequence += 1;
            delegate.query = query;
            delegate.rows.clear();
            delegate.error = None;
            delegate.loading = false;
            delegate.has_more = true;
            delegate.fetch_page(cx);
            table.clear_selection(cx);
            table.scroll_to_row(0, cx);
            cx.notify();
        });
        cx.notify();
    }
    pub(super) fn render_apple_accounts(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.settings.apple_accounts;
        let delegate = view.table.read(cx).delegate();
        let show = delegate.show_passwords;
        v_flex()
            .id("settings-apple-accounts")
            .debug_selector(|| "settings-apple-accounts".into())
            .gap_4()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .flex_shrink_0()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&view.query)
                                .prefix(IconName::Search)
                                .cleanable(true),
                        ),
                    )
                    .child(
                        Switch::new("apple-passwords-visible")
                            .label("显示密码")
                            .checked(show)
                            .on_click(cx.listener(|this, value: &bool, _, cx| {
                                this.settings.apple_accounts.table.update(cx, |s, cx| {
                                    s.delegate_mut().show_passwords = *value;
                                    cx.notify();
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("apple-accounts-refresh")
                            .outline()
                            .icon(IconName::Redo)
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| this.load_apple_accounts(cx))),
                    ),
            )
            .when_some(delegate.error.as_ref(), |v, error| {
                v.child(gpui_component::alert::Alert::error(
                    "apple-accounts-error",
                    error.clone(),
                ))
            })
            .child(
                div()
                    .debug_selector(|| "apple-accounts-table".into())
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .key_context("AppleAccounts")
                    .on_action(cx.listener(
                        |this, _: &crate::actions::AppleAccountCopyCell, _, cx| {
                            this.copy_apple_account_cell(cx);
                            cx.stop_propagation();
                        },
                    ))
                    .child(
                        DataTable::new(&view.table)
                            .bordered(true)
                            .stripe(true)
                            .scrollbar_visible(false, true),
                    )
                    .when(!delegate.rows.is_empty(), |viewport| {
                        // Paint the standard scrollbar above the pinned rail rather
                        // than reserving a permanent empty strip beside its button.
                        viewport.child(
                            deferred(
                                div()
                                    .absolute()
                                    .right_0()
                                    .top(
                                        gpui_component::Size::default().table_row_height() + px(1.),
                                    )
                                    .bottom_0()
                                    .w(Scrollbar::width())
                                    .child(
                                        Scrollbar::vertical(
                                            &view.table.read(cx).vertical_scroll_handle,
                                        )
                                        .viewport_from_layout()
                                        .max_fps(60),
                                    ),
                            )
                            .with_priority(1),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::SettingsPage;
    use gpui::{AppContext, TestAppContext, px, size};

    #[gpui::test]
    fn note_editor_shows_buttons_and_persists_only_on_save(cx: &mut TestAppContext) {
        use rv_core::{StorePaths, workspace::WorkspaceStore};
        let (app, cx, dir) = crate::app::ui_tests::setup(cx, vec![]);
        let paths = StorePaths::in_dir(dir.path().into());
        let account = WorkspaceStore::open(&paths)
            .unwrap()
            .prepare_apple_login(
                "note@example.test",
                "Fixture123",
                None,
                None,
                &serde_json::json!({}),
            )
            .unwrap()
            .account;
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.edit_apple_account_note(account.clone(), window, cx)
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("apple-account-note-save").is_some());
        assert!(cx.debug_bounds("apple-account-note-cancel").is_some());
        cx.simulate_input("需要复查");
        crate::app::ui_tests::click(cx, "apple-account-note-save");
        let saved = WorkspaceStore::open(&paths)
            .unwrap()
            .apple_account(&account.apple_id)
            .unwrap()
            .unwrap();
        assert_eq!(saved.note, "需要复查");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("apple-account-note-save").is_none());
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.edit_apple_account_note(saved.clone(), window, cx)
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("取消的草稿");
        crate::app::ui_tests::click(cx, "apple-account-note-cancel");
        assert_eq!(
            WorkspaceStore::open(&paths)
                .unwrap()
                .apple_account(&account.apple_id)
                .unwrap()
                .unwrap()
                .note,
            "需要复查"
        );
    }

    #[gpui::test]
    fn account_table_tracks_settings_height(cx: &mut TestAppContext) {
        let (app, cx, _dir) = crate::app::ui_tests::setup(cx, vec![]);
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_settings(window, cx);
                app.select_settings_page(SettingsPage::AppleAccounts, window, cx);
            });
        });
        cx.run_until_parked();
        let mut heights = Vec::new();
        for height in [600., 900.] {
            cx.simulate_resize(size(px(1100.), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let settings = cx.debug_bounds("settings-page").unwrap();
            let content = cx.debug_bounds("settings-apple-accounts").unwrap();
            let table = cx.debug_bounds("apple-accounts-table").unwrap();
            assert!(content.top() >= settings.top());
            assert!(content.bottom() <= settings.bottom());
            assert!(table.top() > content.top());
            assert_eq!(table.bottom(), content.bottom());
            assert!(table.size.width > px(700.));
            let actions = cx.debug_bounds("apple-accounts-actions-header").unwrap();
            assert!((actions.right() - table.right()).abs() <= px(1.));
            assert_eq!(actions.size.width, super::ACTIONS_WIDTH);
            heights.push(table.size.height);
        }
        assert_eq!(heights[1] - heights[0], px(300.));
    }
}
