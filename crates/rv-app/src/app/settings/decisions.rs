//! Local decision history; selecting a row never submits an offer.
use super::*;
use chrono::{DateTime, Local};
use gpui_component::{
    Sizable,
    description_list::{DescriptionItem, DescriptionList},
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectState},
    table::{Column, DataTable, TableDelegate, TableState},
};
use rv_business::chat::offer_rules::{self, Decision};

pub(super) struct DecisionsView {
    sequence: u64,
    query: Entity<InputState>,
    decision: Entity<SelectState<Vec<String>>>,
    status: Entity<SelectState<Vec<String>>>,
    period: Entity<SelectState<Vec<String>>>,
    table: Entity<TableState<DecisionTable>>,
    selected: Option<Decision>,
}
struct DecisionTable {
    rows: Vec<Decision>,
    columns: Vec<Column>,
    owner: WeakEntity<AddressBookApp>,
}
impl DecisionsView {
    pub fn new(window: &mut Window, cx: &mut Context<AddressBookApp>) -> Self {
        let owner = cx.entity().downgrade();
        Self {
            sequence: 0,
            selected: None,
            query: cx.new(|cx| InputState::new(window, cx).placeholder("搜索店铺、商品或买家")),
            decision: cx.new(|cx| {
                SelectState::new(
                    vec![
                        "全部决策".into(),
                        "同意".into(),
                        "拒绝".into(),
                        "跳过".into(),
                    ],
                    None,
                    window,
                    cx,
                )
            }),
            status: cx.new(|cx| {
                SelectState::new(
                    vec![
                        "全部状态".into(),
                        "待执行".into(),
                        "执行中".into(),
                        "已确认".into(),
                        "已提交".into(),
                        "失败".into(),
                        "结果待确认".into(),
                        "已取消".into(),
                    ],
                    None,
                    window,
                    cx,
                )
            }),
            period: cx.new(|cx| {
                SelectState::new(vec!["全部时间".into(), "今天".into()], None, window, cx)
            }),
            table: cx.new(|cx| {
                TableState::new(
                    DecisionTable {
                        rows: vec![],
                        owner,
                        columns: [
                            ("time", "时间", 120.),
                            ("product", "店铺 / 商品", 230.),
                            ("price", "买家报价", 100.),
                            ("decision", "决策", 80.),
                            ("status", "执行状态", 110.),
                        ]
                        .into_iter()
                        .map(|(key, title, width)| {
                            Column::new(key, title).width(px(width)).movable(false)
                        })
                        .collect(),
                    },
                    window,
                    cx,
                )
            }),
        }
    }
}
fn decision_label(value: &str) -> &str {
    match value {
        "accept" => "同意",
        "reject" => "拒绝",
        "skip" => "跳过",
        v => v,
    }
}
fn status_label(value: &str) -> &str {
    match value {
        "pending" => "待执行",
        "running" => "执行中",
        "confirmed" => "已确认",
        "submitted" => "已提交",
        "failed" => "失败",
        "unknown" => "结果待确认",
        "cancelled" => "已取消",
        "skipped" => "已跳过",
        v => v,
    }
}
fn money(row: &Decision, key: &str) -> String {
    row.snapshot[key]
        .as_i64()
        .map(|v| {
            format!(
                "{} {}",
                offer_rules::decimal(v),
                row.snapshot["currency"].as_str().unwrap_or("")
            )
        })
        .unwrap_or_else(|| "—".into())
}
fn at(value: i64) -> String {
    DateTime::from_timestamp(value, 0)
        .map(|v| v.with_timezone(&Local).format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}
impl TableDelegate for DecisionTable {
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
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let entry = &self.rows[row];
        if col == 1 {
            let owner = self.owner.clone();
            let selected = entry.clone();
            let mut avatar = gpui_component::avatar::Avatar::new().small();
            if let Some(path) = &entry.image_path {
                avatar = avatar.src(path.clone());
            }
            return h_flex()
                .gap_2()
                .items_center()
                .child(avatar)
                .child(
                    Button::new(SharedString::from(format!("offer-decision-{}", entry.id)))
                        .ghost()
                        .small()
                        .label(format!(
                            "{} · {}",
                            entry.snapshot["shop"].as_str().unwrap_or("店铺"),
                            entry.snapshot["product_title"].as_str().unwrap_or("商品")
                        ))
                        .on_click(move |_, _, cx| {
                            if let Some(owner) = owner.upgrade() {
                                owner.update(cx, |this, cx| {
                                    this.settings.decisions.selected = Some(selected.clone());
                                    cx.notify();
                                });
                            }
                        }),
                )
                .into_any_element();
        }
        let value = match col {
            0 => at(entry.created_at),
            2 => money(entry, "offer_minor"),
            3 => decision_label(&entry.decision).into(),
            4 => status_label(&entry.status).into(),
            _ => String::new(),
        };
        div().text_sm().child(value).into_any_element()
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        crate::ui::empty_state("暂无自动决策", cx)
    }
}
impl AddressBookApp {
    pub(super) fn subscribe_decisions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.subscribe_in(
            &self.settings.decisions.query,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.load_offer_decisions(cx);
                }
            },
        ));
        for state in [
            &self.settings.decisions.decision,
            &self.settings.decisions.status,
            &self.settings.decisions.period,
        ] {
            self._subscriptions.push(cx.subscribe_in(
                state,
                window,
                |this, _, event: &SelectEvent<Vec<String>>, _, cx| {
                    if matches!(event, SelectEvent::Confirm(_)) {
                        this.load_offer_decisions(cx);
                    }
                },
            ));
        }
    }
    pub(in crate::app) fn load_offer_decisions(&mut self, cx: &mut Context<Self>) {
        let view = &mut self.settings.decisions;
        view.sequence += 1;
        let sequence = view.sequence;
        let query = view.query.read(cx).value().to_string();
        let decision = view.decision.read(cx).selected_value().cloned();
        let status = view.status.read(cx).selected_value().cloned();
        let today = view
            .period
            .read(cx)
            .selected_value()
            .is_some_and(|s| s == "今天");
        let paths = self.book.paths().clone();
        cx.spawn(async move |this, cx| {
            let result =
                cx.background_executor()
                    .spawn(async move {
                        offer_rules::decisions(&paths, &query).map(|rows| {
                            rows.into_iter()
                                .filter(|r| {
                                    decision.as_deref().is_none_or(|s| {
                                        s == "全部决策" || s == decision_label(&r.decision)
                                    }) && status.as_deref().is_none_or(|s| {
                                        s == "全部状态" || s == status_label(&r.status)
                                    }) && (!today
                                        || DateTime::from_timestamp(r.created_at, 0).is_some_and(
                                            |v| {
                                                v.with_timezone(&Local).date_naive()
                                                    == Local::now().date_naive()
                                            },
                                        ))
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .await;
            let _ = this.update(cx, |this, cx| {
                if this.settings.decisions.sequence != sequence {
                    return;
                }
                match result {
                    Ok(rows) => {
                        let previous = this
                            .settings
                            .decisions
                            .selected
                            .as_ref()
                            .map(|d| d.id.clone());
                        this.settings.decisions.selected = previous
                            .and_then(|id| rows.iter().find(|d| d.id == id).cloned())
                            .or_else(|| rows.first().cloned());
                        this.settings.decisions.table.update(cx, |table, cx| {
                            table.delegate_mut().rows = rows;
                            table.refresh(cx);
                            cx.notify();
                        });
                    }
                    Err(error) => this.set_error_status(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn render_offer_decisions(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = &self.settings.decisions;
        let mut detail = v_flex().gap_3().w(px(300.)).flex_shrink_0();
        if let Some(row) = &view.selected {
            let app = row.app_id.clone();
            let key = row.conversation_id.clone();
            detail = detail
                .child(crate::typography::label(
                    row.snapshot["product_title"]
                        .as_str()
                        .unwrap_or("商品")
                        .to_owned(),
                    cx,
                ))
                .child(crate::typography::caption(
                    format!(
                        "{} · {}",
                        row.snapshot["shop"].as_str().unwrap_or(""),
                        at(row.created_at)
                    ),
                    cx,
                ))
                .child(
                    DescriptionList::horizontal().columns(1).children(
                        [
                            ("决策", decision_label(&row.decision).to_string()),
                            ("执行状态", status_label(&row.status).to_string()),
                            ("商品原价", money(row, "listing_minor")),
                            ("买家报价", money(row, "offer_minor")),
                            ("同意边界", money(row, "accept_minor")),
                            ("拒绝边界", money(row, "reject_minor")),
                            ("规则版本", row.snapshot["rule_version"].to_string()),
                            ("原因", row.reason.clone()),
                        ]
                        .into_iter()
                        .map(|(label, value)| DescriptionItem::new(label).value(value)),
                    ),
                )
                .children(
                    row.timeline
                        .iter()
                        .map(|s| crate::typography::caption(s.clone(), cx)),
                )
                .child(
                    Button::new("decision-open-chat")
                        .label("打开会话")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_chat_conversation(app.clone(), key.clone(), window, cx);
                        })),
                );
        } else {
            detail = detail.child(crate::typography::caption("选择一条记录查看计算过程", cx));
        }
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&view.query)
                                .prefix(IconName::Search)
                                .cleanable(true),
                        ),
                    )
                    .child(
                        div()
                            .w_32()
                            .child(Select::new(&view.decision).placeholder("全部决策")),
                    )
                    .child(
                        div()
                            .w_32()
                            .child(Select::new(&view.status).placeholder("全部状态")),
                    )
                    .child(
                        div()
                            .w_32()
                            .child(Select::new(&view.period).placeholder("全部时间")),
                    )
                    .child(
                        Button::new("decisions-refresh")
                            .outline()
                            .icon(IconName::Redo)
                            .label("刷新")
                            .on_click(cx.listener(|this, _, _, cx| this.load_offer_decisions(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_4()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(480.))
                            .child(DataTable::new(&view.table).bordered(true).stripe(true)),
                    )
                    .child(detail),
            )
            .child(crate::typography::caption(
                "最多显示最近 500 条；决策按收到报价时的规则与商品原价保存。",
                cx,
            ))
            .into_any_element()
    }
}
