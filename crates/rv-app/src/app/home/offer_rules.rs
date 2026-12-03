//! Native global/product rule editor with aligned numeric inputs.
use super::*;
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    IconName, Sizable, StyledExt, WindowExt,
    alert::Alert,
    avatar::Avatar,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent},
    radio::{Radio, RadioGroup},
    switch::Switch,
    v_flex,
};
use rv_business::chat::offer_rules::{self, Rule, Threshold};

#[derive(Clone)]
struct ProductTarget {
    app: AppId,
    id: String,
    title: String,
    price: String,
    image: Option<std::path::PathBuf>,
}
struct Editor {
    enabled: bool,
    follows: bool,
    amount: bool,
    mixed: bool,
    error: Option<String>,
    paths: StorePaths,
    target: Option<ProductTarget>,
    owner: WeakEntity<AddressBookApp>,
    accept: Entity<InputState>,
    reject: Entity<InputState>,
    currency: Entity<InputState>,
    last_rule: Rule,
    last_saved: String,
    dirty: bool,
    saved: bool,
    pending: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}
impl Editor {
    fn rule(&self, cx: &App) -> Result<Rule, String> {
        if self.mixed {
            return Err("请选择统一的计算方式，原规则尚未改动".into());
        }
        let parse = |value: &str| {
            let value = value.trim();
            if value.is_empty() {
                return Ok(None);
            }
            if value.contains('%') {
                return Err("只需填写数字，单位由计算方式决定".to_string());
            }
            offer_rules::parse_threshold(&if self.amount {
                value.to_string()
            } else {
                format!("{value}%")
            })
        };
        Ok(Rule {
            enabled: self.enabled,
            accept: parse(self.accept.read(cx).value().as_ref())?,
            reject: parse(self.reject.read(cx).value().as_ref())?,
            currency: if self.amount {
                Some(self.currency.read(cx).value().trim().to_uppercase()).filter(|s| !s.is_empty())
            } else {
                None
            },
        })
    }
    fn persist_rule(&mut self, rule: Rule) -> Result<(), String> {
        let fingerprint = serde_json::to_string(&rule).map_err(|e| e.to_string())?;
        if fingerprint != self.last_saved {
            if let Some(target) = &self.target {
                offer_rules::save(&self.paths, &target.app, Some(&target.id), &rule)?;
            } else {
                offer_rules::save_global(&self.paths, &rule)?;
            }
        }
        self.last_saved = fingerprint;
        self.last_rule = rule;
        Ok(())
    }
    fn save_now(&mut self, cx: &mut Context<Self>) {
        self.pending.take();
        if !self.dirty {
            return;
        }
        let result = (|| {
            if self
                .owner
                .upgrade()
                .is_none_or(|owner| owner.read(cx).read_only)
            {
                return Err("当前无法保存规则".into());
            }
            if self.follows
                && let Some(target) = &self.target
            {
                if self.last_saved != "inherit" {
                    offer_rules::remove_override(&self.paths, &target.app, &target.id)?;
                }
                self.last_saved = "inherit".into();
                return Ok(());
            }
            if let Err(error) = self.rule(cx).and_then(|rule| self.persist_rule(rule)) {
                if !self.enabled {
                    // Disabling remains available with an invalid draft, without claiming that draft was saved.
                    let mut previous = self.last_rule.clone();
                    previous.enabled = false;
                    self.persist_rule(previous)?;
                    return Err(format!("输入未保存：{error}；自动处理已关闭"));
                }
                return Err(error);
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.error = None;
                self.dirty = false;
                self.saved = true;
            }
            Err(error) => {
                self.error = Some(error);
                self.saved = false;
            }
        }
        cx.notify();
        if let Some(owner) = self.owner.upgrade() {
            owner.update(cx, |_, cx| cx.notify());
        }
    }
    fn changed(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.dirty = true;
        self.saved = false;
        self.error = None;
        if immediate {
            self.save_now(cx);
            return;
        }
        let keep_alive = cx.entity();
        // Keep the pending edit alive briefly even if the dialog closes.
        self.pending = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = keep_alive.update(cx, |editor, cx| {
                if let Some(task) = editor.pending.take() {
                    task.detach();
                }
                editor.save_now(cx);
            });
        }));
        cx.notify();
    }
}
fn number(threshold: Option<&Threshold>) -> String {
    threshold
        .map(|t| match t {
            Threshold::Ratio(n) => offer_rules::decimal(i64::from(*n)),
            Threshold::Amount(n) => offer_rules::decimal(*n),
        })
        .unwrap_or_default()
}
impl AddressBookApp {
    pub(in crate::app) fn edit_global_offer_rule(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_offer_rule_editor(None, window, cx);
    }
    pub(in crate::app) fn edit_offer_rule(
        &mut self,
        product: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = product else {
            self.edit_global_offer_rule(window, cx);
            return;
        };
        let Some(app) = self.home.editing.as_ref().map(|a| a.id.clone()) else {
            return;
        };
        let row = self.home.business.page.rows.iter().find(|r| r.id == id);
        let target = ProductTarget {
            app,
            id,
            title: row
                .map(|r| r.title.clone())
                .unwrap_or_else(|| "商品".into()),
            price: row.map(|r| r.visual.price.clone()).unwrap_or_default(),
            image: row.and_then(|r| r.visual.image_path.clone()),
        };
        self.open_offer_rule_editor(Some(target), window, cx);
    }
    fn open_offer_rule_editor(
        &mut self,
        target: Option<ProductTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let paths = self.book.paths().clone();
        let loaded = (|| {
            let global = offer_rules::load_global(&paths)?;
            if let Some(target) = &target {
                Ok((
                    offer_rules::load(&paths, &target.app, Some(&target.id))?,
                    global,
                    offer_rules::follows_global(&paths, &target.app, &target.id)?,
                ))
            } else {
                Ok::<_, String>((global.clone(), global, false))
            }
        })();
        let (rule, global, follows) = match loaded {
            Ok(value) => value,
            Err(error) => {
                self.set_error_status(error, cx);
                return;
            }
        };
        let accept_amount = matches!(rule.accept, Some(Threshold::Amount(_)));
        let reject_amount = matches!(rule.reject, Some(Threshold::Amount(_)));
        let mixed =
            rule.accept.is_some() && rule.reject.is_some() && accept_amount != reject_amount;
        let accept = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(number(rule.accept.as_ref()))
                .placeholder("留空")
        });
        let reject = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(number(rule.reject.as_ref()))
                .placeholder("留空")
        });
        let currency = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(rule.currency.clone().unwrap_or_default())
                .placeholder("如 EUR")
        });
        let owner = cx.entity();
        let state = cx.new(|cx| {
            let subscriptions = [&accept, &reject, &currency]
                .into_iter()
                .map(|input| {
                    cx.subscribe(input, |editor: &mut Editor, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            editor.changed(false, cx);
                        }
                    })
                })
                .collect();
            Editor {
                enabled: rule.enabled,
                follows,
                amount: matches!(
                    rule.accept.as_ref().or(rule.reject.as_ref()),
                    Some(Threshold::Amount(_))
                ),
                mixed,
                error: None,
                paths: paths.clone(),
                target: target.clone(),
                owner: owner.downgrade(),
                accept: accept.clone(),
                reject: reject.clone(),
                currency: currency.clone(),
                last_rule: rule.clone(),
                last_saved: if target.is_some() && follows {
                    "inherit".into()
                } else {
                    serde_json::to_string(&rule).unwrap()
                },
                dirty: false,
                saved: false,
                pending: None,
                _subscriptions: subscriptions,
            }
        });
        window.open_dialog(cx, move |dialog, _, cx| {
            let editor = state.read(cx);
            let editable = target.is_none() || !editor.follows;
            let mut content = v_flex().gap_3();
            if let Some(product) = &target {
                let mut avatar = Avatar::new();
                if let Some(path) = &product.image {
                    avatar = avatar.src(path.clone());
                }
                content = content.child(
                    h_flex().gap_2().items_center().child(avatar).child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().text_sm().text_ellipsis().child(product.title.clone()))
                            .child(crate::typography::caption(product.price.clone(), cx)),
                    ),
                );
                let source = state.clone();
                content = content.child(
                    RadioGroup::horizontal("offer-rule-source")
                        .selected_index(Some(usize::from(!editor.follows)))
                        .children([
                            Radio::new("offer-follow-global")
                                .small()
                                .font_normal()
                                .label("跟随全局"),
                            Radio::new("offer-custom")
                                .small()
                                .font_normal()
                                .label("单独设置"),
                        ])
                        .on_click(move |index: &usize, _, cx| {
                            source.update(cx, |s, cx| {
                                s.follows = *index == 0;
                                s.changed(true, cx);
                            })
                        }),
                );
            }
            if editable {
                let toggle = state.clone();
                let mode = state.clone();
                content = content
                    .child(
                        Switch::new("offer-rule-enabled")
                            .small()
                            .label("启用")
                            .checked(editor.enabled)
                            .text_sm()
                            .font_normal()
                            .on_click(move |value: &bool, _, cx| {
                                toggle.update(cx, |s, cx| {
                                    s.enabled = *value;
                                    s.changed(true, cx);
                                })
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(crate::typography::label("计算方式", cx))
                            .child(
                                RadioGroup::horizontal("offer-rule-basis")
                                    .selected_index(if editor.mixed {
                                        None
                                    } else {
                                        Some(usize::from(editor.amount))
                                    })
                                    .children([
                                        Radio::new("offer-ratio")
                                            .small()
                                            .font_normal()
                                            .label("百分比"),
                                        Radio::new("offer-amount")
                                            .small()
                                            .font_normal()
                                            .label("固定金额"),
                                    ])
                                    .on_click(move |index: &usize, _, cx| {
                                        mode.update(cx, |s, cx| {
                                            s.amount = *index == 1;
                                            s.mixed = false;
                                            s.changed(true, cx);
                                        })
                                    }),
                            ),
                    );
                // Aligned columns: action, condition, compact native input with unit suffix.
                for (label, condition, input, original_amount) in [
                    ("同意", "报价 ≥", &accept, accept_amount),
                    ("拒绝", "报价 <", &reject, reject_amount),
                ] {
                    let unit = if if editor.mixed {
                        original_amount
                    } else {
                        editor.amount
                    } {
                        currency.read(cx).value().trim().to_uppercase()
                    } else {
                        "%".into()
                    };
                    content = content.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().w_16().child(crate::typography::label(label, cx)))
                            .child(
                                div()
                                    .w_16()
                                    .child(crate::typography::caption(condition, cx)),
                            )
                            .child(
                                div().w_32().child(
                                    Input::new(input)
                                        .small()
                                        .suffix(crate::typography::caption(unit, cx)),
                                ),
                            ),
                    );
                }
                if editor.amount || editor.mixed {
                    content = content.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().w_16().child(crate::typography::label("币种", cx)))
                            .child(div().w_16())
                            .child(div().w_32().child(Input::new(&currency).small())),
                    );
                }
                if editor.mixed {
                    content = content.child(Alert::warning(
                        "offer-mixed-units",
                        "原规则使用不同单位，请选择统一的计算方式后保存。",
                    ));
                }
                content = content.child(crate::typography::caption(
                    if editor.amount {
                        "仅处理相同币种，其余保留人工处理。"
                    } else {
                        "按商品原价计算，其余保留人工处理。"
                    },
                    cx,
                ));
            } else {
                for (label, condition, threshold) in
                    [("同意", "≥", &global.accept), ("拒绝", "<", &global.reject)]
                {
                    let value = threshold
                        .as_ref()
                        .map(|t| {
                            format!(
                                "{condition} {}{}",
                                t.display(),
                                if matches!(t, Threshold::Amount(_)) {
                                    global.currency.as_deref().unwrap_or("")
                                } else {
                                    ""
                                }
                            )
                        })
                        .unwrap_or_else(|| "未设置".into());
                    content = content.child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(div().w_16().child(crate::typography::label(label, cx)))
                            .child(crate::typography::caption(value, cx)),
                    );
                }
                content = content.child(crate::typography::caption(
                    if global.enabled {
                        "当前商品使用全局规则。"
                    } else {
                        "全局规则尚未启用，当前商品不会自动处理。"
                    },
                    cx,
                ));
                let owner = owner.clone();
                content = content.child(
                    h_flex().justify_end().child(
                        Button::new("offer-edit-global")
                            .ghost()
                            .small()
                            .icon(IconName::Settings2)
                            .tooltip("编辑全局规则")
                            .accessibility_label("编辑全局规则")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                owner
                                    .update(cx, |this, cx| this.edit_global_offer_rule(window, cx));
                            }),
                    ),
                );
            }
            content = content.when_some(editor.error.as_ref(), |v, error| {
                v.child(Alert::error("offer-rule-error", error.clone()))
            });
            if editor.saved {
                content = content.child(
                    h_flex()
                        .justify_end()
                        .child(crate::typography::caption("已保存", cx)),
                );
            }
            let close_state = state.clone();
            let owner = owner.clone();
            dialog
                .title(if target.is_some() {
                    "商品报价规则"
                } else {
                    "全局报价规则"
                })
                .width(px(380.))
                .child(content)
                .on_close(move |_, _, cx| {
                    let error = close_state.update(cx, |editor, cx| {
                        editor.save_now(cx);
                        editor.error.clone()
                    });
                    if let Some(error) = error {
                        owner.update(cx, |this, cx| this.set_error_status(error, cx));
                    }
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI emits #[test]; avoid resolving it back to the glob-imported GPUI macro.
    use std::prelude::v1::test;
    #[gpui::test]
    fn autosave_keeps_valid_values_disables_invalid_drafts_and_deduplicates(
        cx: &mut gpui::TestAppContext,
    ) {
        let (app, cx, _dir) = crate::app::ui_tests::setup(cx, vec![]);
        let state = cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.home.task_worker.take();
                let accept = cx.new(|cx| InputState::new(window, cx).default_value("60"));
                let reject = cx.new(|cx| InputState::new(window, cx).default_value("60"));
                let currency = cx.new(|cx| InputState::new(window, cx));
                let paths = app.book.paths().clone();
                let owner = cx.entity().downgrade();
                let initial = Rule::default();
                cx.new(|_| Editor {
                    enabled: true,
                    follows: false,
                    amount: false,
                    mixed: false,
                    error: None,
                    paths,
                    target: None,
                    owner,
                    accept,
                    reject,
                    currency,
                    last_saved: serde_json::to_string(&initial).unwrap(),
                    last_rule: initial,
                    dirty: true,
                    saved: false,
                    pending: None,
                    _subscriptions: vec![],
                })
            })
        });
        let paths = app.read_with(cx, |app, _| app.book.paths().clone());
        let version = || {
            WorkspaceStore::open(&paths)
                .unwrap()
                .business_read(|db| {
                    Ok(db.query_row(
                        "SELECT version FROM offer_rules WHERE id='global'",
                        [],
                        |r| r.get::<_, i64>(0),
                    )?)
                })
                .unwrap()
        };
        cx.update(|_, cx| state.update(cx, |editor, cx| editor.save_now(cx)));
        assert_eq!(version(), 1);
        assert!(offer_rules::load_global(&paths).unwrap().enabled);
        cx.update(|_, cx| {
            state.update(cx, |editor, cx| {
                editor.dirty = true;
                editor.save_now(cx);
            })
        });
        assert_eq!(version(), 1);
        cx.update(|window, cx| {
            state.update(cx, |editor, cx| {
                editor
                    .accept
                    .update(cx, |input, cx| input.set_value("invalid", window, cx));
                editor.changed(true, cx);
            })
        });
        assert_eq!(version(), 1);
        assert!(state.read_with(cx, |editor, _| editor.error.is_some() && !editor.saved));
        cx.update(|_, cx| {
            state.update(cx, |editor, cx| {
                editor.enabled = false;
                editor.changed(true, cx);
            })
        });
        let saved = offer_rules::load_global(&paths).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.accept, Some(Threshold::Ratio(6000)));
        assert_eq!(version(), 2);
        cx.update(|_, cx| state.update(cx, |editor, cx| editor.save_now(cx)));
        assert_eq!(version(), 2);
        app.update(cx, |app, _| app.read_only = true);
        cx.update(|_, cx| {
            state.update(cx, |editor, cx| {
                editor.enabled = true;
                editor.changed(true, cx);
            })
        });
        assert_eq!(version(), 2);
        assert!(!offer_rules::load_global(&paths).unwrap().enabled);
    }
}
