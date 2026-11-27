use super::mailbox_service::{self, MailboxSummary, Request};
use super::*;
use crate::assets::FunctionIcon;
use gpui_component::{
    WindowExt,
    alert::Alert,
    form::{Field, Form},
    input::{Input, Textarea, TextareaState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    tab::{Tab, TabBar},
};
use rv_session::mailbox::MailMessage;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MailboxTab {
    Fetch,
    Accounts,
}

impl SelectItem for MailboxSummary {
    type Value = String;
    fn title(&self) -> SharedString {
        self.email.clone().into()
    }
    fn value(&self) -> &String {
        &self.id
    }
}

pub(super) struct MailboxUI {
    pub(super) open: bool,
    tab: MailboxTab,
    accounts: Vec<MailboxSummary>,
    select: Entity<SelectState<Vec<MailboxSummary>>>,
    credentials_text: Entity<TextareaState>,
    body: Entity<TextareaState>,
    code_input: Entity<InputState>,
    mail: Option<MailMessage>,
    busy: bool,
    failed: bool,
    message: String,
    _select_subscription: Subscription,
    _import_subscription: Subscription,
}

impl MailboxUI {
    pub fn new(window: &mut Window, cx: &mut Context<SessionView>) -> Self {
        let select = cx.new(|cx| SelectState::new(Vec::<MailboxSummary>::new(), None, window, cx));
        let subscription = cx.subscribe(
            &select,
            |this, _, _: &SelectEvent<Vec<MailboxSummary>>, cx| {
                this.mailbox.mail = None;
                this.mailbox.message.clear();
                this.mailbox.failed = false;
                cx.notify();
            },
        );
        let credentials_text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .placeholder("粘贴邮箱资料，每行一个邮箱")
        });
        let import_subscription = cx.observe(&credentials_text, |_, _, cx| cx.notify());
        Self {
            open: false,
            tab: MailboxTab::Fetch,
            accounts: Vec::new(),
            select,
            credentials_text,
            body: cx.new(|cx| TextareaState::new(window, cx).rows(8)),
            code_input: cx.new(|cx| InputState::new(window, cx)),
            mail: None,
            busy: false,
            failed: false,
            message: String::new(),
            _select_subscription: subscription,
            _import_subscription: import_subscription,
        }
    }
}

impl SessionView {
    pub(super) fn toggle_mailbox_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mailbox.open {
            self.close_mailbox_panel(window, cx);
            return;
        }
        self.mailbox.open = true;
        let released = self.keys.release_all();
        self.send_keys(released);
        self.command_paste_pressed = false;
        self.functions.open = false;
        self.apps.picker_open = false;
        self.show_menu = false;
        self.session_menu = None;
        self.info_open = false;
        self.notifications.open = false;
        self.run_mailbox_request(Request::Load, cx);
        self.focus_mailbox_input(window, cx);
        cx.notify();
    }
    fn focus_mailbox_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mailbox.tab == MailboxTab::Accounts || self.mailbox.accounts.is_empty() {
            self.mailbox.credentials_text.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.mailbox.select.update(cx, |select, cx| select.focus(window, cx));
        }
    }
    fn close_mailbox_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mailbox.open = false;
        self.focus.focus(window, cx);
        cx.notify();
    }
    fn run_mailbox_request(&mut self, request: Request, cx: &mut Context<Self>) {
        if self.mailbox.busy {
            return;
        }
        self.mailbox.mail = None;
        self.mailbox.busy = true;
        self.mailbox.failed = false;
        self.mailbox.message = match &request {
            Request::Load => "正在加载邮箱…",
            Request::Import(_) => "正在保存邮箱…",
            Request::Delete(_) => "正在删除邮箱…",
            Request::Fetch(_) => "正在读取最新邮件…",
        }
        .into();
        let paths = self.store_paths.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { mailbox_service::run(paths, request) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.mailbox.busy = false;
                match result {
                    Ok(outcome) => {
                        if let Some(accounts) = outcome.accounts {
                            let selected = outcome
                                .selected
                                .or_else(|| this.mailbox.select.read(cx).selected_value().cloned())
                                .filter(|id| accounts.iter().any(|a| &a.id == id))
                                .or_else(|| accounts.first().map(|a| a.id.clone()));
                            this.mailbox.select.update(cx, |select, cx| {
                                select.set_items(accounts.clone(), window, cx);
                                select.set_selected_index(None, window, cx);
                                if let Some(id) = selected {
                                    select.set_selected_value(&id, window, cx);
                                }
                            });
                            this.mailbox.accounts = accounts;
                            if this.mailbox.accounts.is_empty() {
                                this.mailbox.tab = MailboxTab::Accounts;
                            }
                        }
                        if outcome.imported > 0 {
                            this.mailbox
                                .credentials_text
                                .update(cx, |input, cx| input.set_value("", window, cx));
                            this.mailbox.tab = MailboxTab::Fetch;
                        }
                        if let Some(mail) = outcome.mail {
                            this.mailbox.body.update(cx, |input, cx| {
                                input.set_value(mail.body.clone(), window, cx)
                            });
                            this.mailbox.code_input.update(cx, |input, cx| {
                                input.set_value(mail.code.clone().unwrap_or_default(), window, cx)
                            });
                            this.mailbox.mail = Some(mail);
                        }
                        this.mailbox.message = outcome.message;
                        this.mailbox.failed = false;
                        if this.mailbox.open {
                            this.focus_mailbox_input(window, cx);
                        }
                    }
                    Err(error) => {
                        this.mailbox.message = error;
                        this.mailbox.failed = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn fetch_mail_code(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.mailbox.select.read(cx).selected_value().cloned() else {
            return;
        };
        self.run_mailbox_request(Request::Fetch(id), cx);
    }
    fn confirm_delete_mailbox(
        &mut self,
        id: String,
        email: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let owner = owner.clone();
            let id = id.clone();
            alert
                .title("删除邮箱")
                .description(format!("删除 {email} 的本地记录？"))
                .confirm()
                .on_ok(move |_, _, cx| {
                    owner.update(cx, |this, cx| {
                        this.run_mailbox_request(Request::Delete(id.clone()), cx)
                    });
                    true
                })
        });
    }
    pub(super) fn render_mailbox_launcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::toggle_icon_button(
            "mailbox-open",
            IconName::Inbox,
            "邮箱",
            self.mailbox.open,
            cx,
        )
        .on_click(cx.listener(|this, _, window, cx| this.toggle_mailbox_panel(window, cx)))
    }
    pub(super) fn render_mailbox_panel(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::ui::tool_panel(cx)
            .id("mailbox-panel")
            .debug_selector(|| "mailbox-panel".into())
            .absolute()
            .top(px(8.))
            .right(px(8.))
            .w(px(360f32.min((width - 16.).max(100.))))
            .max_h(px((height - 16.).max(100.)))
            .overflow_y_scroll()
            .flex_shrink_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                crate::ui::tool_actions()
                    .child(
                        TabBar::new("mailbox-tabs")
                            .underline()
                            .selected_index(if self.mailbox.tab == MailboxTab::Fetch {
                                0
                            } else {
                                1
                            })
                            .children(
                                [
                                    ("获取邮件", IconName::Inbox),
                                    ("邮箱管理", IconName::Folder),
                                ]
                                .map(|(label, icon)| {
                                    Tab::new()
                                        .aria_label(label)
                                        .child(h_flex().gap_2().child(Icon::new(icon)).child(label))
                                }),
                            )
                            .on_click(cx.listener(|this, index: &usize, window, cx| {
                                this.mailbox.tab = if *index == 0 {
                                    MailboxTab::Fetch
                                } else {
                                    MailboxTab::Accounts
                                };
                                this.focus_mailbox_input(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        crate::ui::icon_button(
                            "mailbox-refresh",
                            FunctionIcon::Refresh,
                            "刷新邮箱列表",
                        )
                        .disabled(self.mailbox.busy)
                        .on_click(
                            cx.listener(|this, _, _, cx| {
                                this.run_mailbox_request(Request::Load, cx)
                            }),
                        ),
                    )
                    .child(
                        crate::ui::icon_button("mailbox-close", IconName::Close, "关闭邮箱")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_mailbox_panel(window, cx)
                            })),
                    ),
            )
            .child(match self.mailbox.tab {
                MailboxTab::Fetch => self.render_mail_fetch(cx),
                MailboxTab::Accounts => self.render_mail_accounts(cx),
            })
            .when(self.mailbox.busy, |panel| {
                panel.child(crate::ui::loading(
                    "mailbox-loading",
                    "正在处理…",
                    self.mailbox.message.clone().into(),
                    cx,
                ))
            })
            .when(
                !self.mailbox.busy && !self.mailbox.message.is_empty(),
                |panel| {
                    panel.child(if self.mailbox.failed {
                        Alert::error("mailbox-status", self.mailbox.message.clone())
                    } else {
                        Alert::info("mailbox-status", self.mailbox.message.clone())
                    })
                },
            )
    }
    fn render_mail_fetch(&self, cx: &mut Context<Self>) -> AnyElement {
        crate::ui::tool_section()
            .child(
                Form::vertical().child(
                    Field::new().label("邮箱").child(
                        Select::new(&self.mailbox.select)
                            .accessibility_label("选择已保存邮箱")
                            .placeholder("请选择邮箱")
                            .disabled(self.mailbox.busy || self.mailbox.accounts.is_empty()),
                    ),
                ),
            )
            .child(
                crate::ui::tool_actions().justify_end().child(
                    Button::new("mailbox-fetch-code")
                        .primary()
                        .label("获取最新邮件")
                        .disabled(
                            self.mailbox.busy
                                || self.mailbox.select.read(cx).selected_value().is_none(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.fetch_mail_code(cx))),
                ),
            )
            .when(self.mailbox.accounts.is_empty(), |panel| {
                panel.child(crate::ui::empty_state(
                    "请先在邮箱管理中粘贴并保存邮箱资料。",
                    cx,
                ))
            })
            .when_some(self.mailbox.mail.as_ref(), |panel, mail| {
                let code = mail.code.clone();
                let date = chrono::DateTime::parse_from_rfc3339(&mail.received_at)
                    .or_else(|_| chrono::DateTime::parse_from_rfc2822(&mail.received_at))
                    .map(|date| {
                        date.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_else(|_| mail.received_at.clone());
                panel.child(
                    crate::ui::tool_section()
                        .child(crate::typography::label(
                            if mail.subject.is_empty() {
                                "无标题".to_owned()
                            } else {
                                mail.subject.clone()
                            },
                            cx,
                        ))
                        .child(crate::typography::caption(mail.sender.clone(), cx).text_ellipsis())
                        .child(crate::typography::caption(date, cx))
                        .when_some(code, |panel, code| {
                            panel.child(
                                crate::ui::tool_actions()
                                    .child(crate::typography::label("验证码", cx))
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.mailbox.code_input).readonly(true),
                                        ),
                                    )
                                    .child(
                                        Button::new("mailbox-copy-code")
                                            .ghost()
                                            .icon(IconName::Copy)
                                            .accessibility_label("复制完整验证码")
                                            .on_click(move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    code.clone(),
                                                ))
                                            }),
                                    ),
                            )
                        })
                        .child(Textarea::new(&self.mailbox.body).readonly(true)),
                )
            })
            .into_any_element()
    }
    fn render_mail_accounts(&self, cx: &mut Context<Self>) -> AnyElement {
        crate::ui::tool_section()
            .child(Form::vertical().child(Field::new().label("导入邮箱")
                .description("每行一条：邮箱----密码----客户端ID----刷新令牌；可追加----备用邮箱----备用邮箱密码。保存后无需重复填写。")
                .child(Textarea::new(&self.mailbox.credentials_text).readonly(self.mailbox.busy))))
            .child(crate::ui::tool_actions().justify_end().child(Button::new("mailbox-save-account").primary().label("导入并保存")
                .disabled(self.mailbox.busy||self.mailbox.credentials_text.read(cx).value().trim().is_empty())
                .on_click(cx.listener(|this,_,_,cx| {let text=this.mailbox.credentials_text.read(cx).value().to_string();this.run_mailbox_request(Request::Import(text),cx);}))))
            .child(crate::typography::label(format!("已保存邮箱（{}）",self.mailbox.accounts.len()),cx))
            .children(self.mailbox.accounts.iter().map(|account| {
                let id=account.id.clone();let fetch_id=id.clone();let email=account.email.clone();
                crate::ui::tool_actions()
                    .child(div().flex_1().min_w_0().text_sm().text_ellipsis().child(email.clone()))
                    .child(Button::new(format!("mailbox-read-{id}")).ghost().icon(IconName::Inbox).accessibility_label("获取邮件")
                        .disabled(self.mailbox.busy).on_click(cx.listener(move |this,_,window,cx| {
                            this.mailbox.select.update(cx,|select,cx|select.set_selected_value(&fetch_id,window,cx));
                            this.mailbox.tab=MailboxTab::Fetch;this.run_mailbox_request(Request::Fetch(fetch_id.clone()),cx);
                        })))
                    .child(Button::new(format!("mailbox-delete-{id}")).ghost().icon(IconName::Delete).accessibility_label("删除邮箱")
                        .disabled(self.mailbox.busy).on_click(cx.listener(move |this,_,window,cx|this.confirm_delete_mailbox(id.clone(),email.clone(),window,cx))))
            }))
            .when(self.mailbox.accounts.is_empty(),|panel|panel.child(crate::ui::empty_state("暂无邮箱",cx)))
            .into_any_element()
    }
}
