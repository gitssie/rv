//! Forwarding destinations come from the current account's native contact list.
use super::*;
use gpui_component::{
    form::{Field, Form},
    select::{Select, SelectEvent, SelectState},
};

#[derive(Clone)]
pub(super) struct ForwardingUi {
    select: Entity<SelectState<Vec<String>>>,
    _subscription: Rc<Subscription>,
    options: Vec<String>,
    loaded: bool,
    pending: Option<(Vec<String>, Option<String>)>,
}

impl ForwardingUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SessionView>) -> Self {
        let select = cx.new(|cx| SelectState::new(Vec::<String>::new(), None, window, cx));
        let subscription = Rc::new(
            cx.subscribe(&select, |_, _, _: &SelectEvent<Vec<String>>, cx| {
                cx.notify()
            }),
        );
        Self {
            select,
            _subscription: subscription,
            options: Vec::new(),
            loaded: false,
            pending: None,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.loaded = false;
        self.options.clear();
        self.pending = Some((Vec::new(), None));
    }

    pub(super) fn selected_email(&self, cx: &App) -> Option<String> {
        self.loaded
            .then(|| self.select.read(cx).selected_value())
            .flatten()
            .filter(|email| self.options.contains(email))
            .cloned()
    }

    pub(super) fn sync(&mut self, window: &mut Window, cx: &mut Context<SessionView>) {
        let Some((options, selected)) = self.pending.take() else {
            return;
        };
        self.select.update(cx, |select, cx| {
            select.set_items(options, window, cx);
            select.set_selected_index(None, window, cx);
            if let Some(selected) = selected {
                select.set_selected_value(&selected, window, cx);
            }
        });
    }
}

fn forwarding_options(
    result: &serde_json::Value,
) -> Result<(Vec<String>, Option<String>), &'static str> {
    let addresses = result["reachable_emails"]
        .as_array()
        .ok_or("未读取到联系邮箱列表，请刷新重试")?;
    let mut options = Vec::<String>::new();
    for value in addresses {
        let address = value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.contains('@') && !s.contains(['\r', '\n']))
            .ok_or("联系邮箱资料不完整，请刷新重试")?;
        if !options
            .iter()
            .any(|item| item.eq_ignore_ascii_case(address))
        {
            options.push(address.to_owned());
        }
    }
    let selected = result["forwarding_email"].as_str().and_then(|current| {
        options
            .iter()
            .find(|address| address.eq_ignore_ascii_case(current))
            .cloned()
    });
    Ok((options, selected))
}

impl SessionView {
    pub(super) fn refresh_forwarding_emails(&mut self, cx: &mut Context<Self>) {
        let Some(spec) = self.functions.selected.filter(|spec| spec.id == "forward") else {
            return;
        };
        if self.functions.busy
            || self.functions.uncertain
            || !self.functions.available
            || self.phase != Phase::Connected
            || self.view_only()
        {
            return;
        }
        self.functions.forwarding.invalidate();
        let Some(account) =
            apple_ui::operation_account(spec, self.functions.account_state.as_ref())
                .map(str::to_owned)
        else {
            self.functions.message = "请先读取当前 Apple 账户".into();
            cx.notify();
            return;
        };
        self.functions.expected_account = Some(account.clone());
        self.functions.busy = true;
        self.functions.failed = false;
        self.functions.result = None;
        self.functions.message = "正在读取联系邮箱…".into();
        // Reuse the normal read-only query worker, while keeping its result in this panel.
        self.handle.function(FunctionCommand::Scoped {
            id: "forward".into(),
            command: Box::new(FunctionCommand::InvokeForAccount {
                id: "email-query".into(),
                text: String::new(),
                apple_id: account,
            }),
        });
        cx.notify();
    }

    pub(super) fn apply_forwarding_email_query(
        &mut self,
        task: u8,
        record: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if task != 31
            || record["method"] != "queryEmail"
            || self
                .functions
                .selected
                .is_none_or(|spec| spec.id != "forward")
        {
            return false;
        }
        if record["status"] != "completed" {
            return false;
        }
        self.functions.busy = false;
        self.functions.operation = None;
        self.functions.challenge = None;
        self.functions.result = None;
        self.functions.forwarding.invalidate();
        let options = if record.get("error").is_some() {
            Err(function_error_message(record))
        } else {
            forwarding_options(&record["result"]).map_err(str::to_owned)
        };
        match options {
            Ok((options, selected)) => {
                self.functions.forwarding.loaded = true;
                self.functions.forwarding.options = options.clone();
                self.functions.forwarding.pending = Some((options, selected));
                self.functions.failed = false;
                self.functions.message = "".into();
            }
            Err(error) => {
                self.functions.failed = true;
                self.functions.message = error.into();
            }
        }
        cx.notify();
        true
    }

    pub(super) fn render_forwarding_email_select(&self, cx: &mut Context<Self>) -> AnyElement {
        let disabled = self.functions.busy || !self.functions.available || self.view_only();
        v_flex()
            .gap_2()
            .child(
                Form::vertical().child(
                    Field::new().label("转发邮箱").child(
                        Select::new(&self.functions.forwarding.select)
                            .accessibility_label("选择联系邮箱作为转发邮箱")
                            .placeholder("请选择联系邮箱")
                            .disabled(
                                disabled
                                    || !self.functions.forwarding.loaded
                                    || self.functions.forwarding.options.is_empty(),
                            ),
                    ),
                ),
            )
            .when(
                self.functions.forwarding.loaded && self.functions.forwarding.options.is_empty(),
                |panel| {
                    panel.child(crate::ui::empty_state(
                        "暂无可选联系邮箱，请先添加并验证联系邮箱。",
                        cx,
                    ))
                },
            )
            .child(
                Button::new("forwarding-email-refresh")
                    .ghost()
                    .icon(FunctionIcon::Refresh)
                    .label("刷新联系邮箱")
                    .disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_forwarding_emails(cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::forwarding_options;
    use serde_json::json;

    #[test]
    fn choices_use_only_contacts_and_select_existing_forwarding_address() {
        let (options, selected) = forwarding_options(&json!({
            "reachable_emails":["first@example.test", "second@example.test", "FIRST@example.test"],
            "primary_email":"unlisted@example.test", "forwarding_email":"SECOND@example.test"
        }))
        .unwrap();
        assert_eq!(options, vec!["first@example.test", "second@example.test"]);
        assert_eq!(selected.as_deref(), Some("second@example.test"));
        assert_eq!(
            forwarding_options(
                &json!({"reachable_emails":[], "forwarding_email":"old@example.test"})
            )
            .unwrap(),
            (vec![], None)
        );
        assert!(forwarding_options(&json!({})).is_err());
        assert!(forwarding_options(&json!({"reachable_emails":[null]})).is_err());
    }
}
