//! Native import preview. Generation happens once, before saving the readable file.
use super::*;
use gpui_component::{
    Disableable,
    button::{Button, ButtonVariants},
    form::{Field, Form},
    h_flex,
    input::Input,
    radio::RadioGroup,
    v_flex,
};
use rv_core::registration::PasswordStyle;

pub(in crate::app) struct ImportDraft {
    pub source: std::path::PathBuf,
    pub rows: Vec<Email>,
}
impl AddressBookApp {
    pub(in crate::app) fn render_registration_import(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        let count = state
            .import_draft
            .as_ref()
            .map(|draft| draft.rows.len())
            .unwrap_or(0);
        v_flex()
            .gap_3()
            .child(crate::typography::caption(
                format!("已识别 {count} 个邮箱；确认后补齐用户名和密码，并另存明文文件。"),
                cx,
            ))
            .child(
                Form::vertical()
                    .child(
                        Field::new().label("批次名称").child(
                            Input::new(&state.import_batch_name).disabled(state.import_saving),
                        ),
                    )
                    .child(
                        Field::new().label("昵称数字后缀").child(
                            RadioGroup::horizontal("registration-import-digits")
                                .children(["2 位", "3 位", "4 位"])
                                .selected_index(Some(
                                    state.import_rules.username_digits.saturating_sub(2) as usize,
                                ))
                                .disabled(state.import_saving)
                                .on_click(cx.listener(|this, index: &usize, _, cx| {
                                    if !this.registration.import_saving && *index < 3 {
                                        this.registration.import_rules.username_digits =
                                            *index as u8 + 2;
                                        cx.notify();
                                    }
                                })),
                        ),
                    )
                    .child(
                        Field::new().label("密码组合（8 位）").child(
                            RadioGroup::horizontal("registration-import-password")
                                .children(["大小写字母＋数字", "小写字母＋数字"])
                                .selected_index(Some(usize::from(
                                    state.import_rules.password_style == PasswordStyle::Lowercase,
                                )))
                                .disabled(state.import_saving)
                                .on_click(cx.listener(|this, index: &usize, _, cx| {
                                    if !this.registration.import_saving && *index < 2 {
                                        this.registration.import_rules.password_style =
                                            if *index == 0 {
                                                PasswordStyle::Mixed
                                            } else {
                                                PasswordStyle::Lowercase
                                            };
                                        cx.notify();
                                    }
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }
    pub(in crate::app) fn render_registration_import_footer(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("registration-import-cancel")
                    .label("取消")
                    .disabled(self.registration.import_saving)
                    .on_click(cx.listener(|this, _, _, cx| this.close_modal(cx))),
            )
            .child(
                Button::new("registration-import-confirm")
                    .primary()
                    .label(if self.registration.import_saving {
                        "正在导入…"
                    } else {
                        "生成并导入"
                    })
                    .disabled(
                        self.registration.import_saving
                            || self.registration.import_draft.is_none()
                            || self.read_only,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_registration_import(window, cx)
                    })),
            )
            .into_any_element()
    }
    pub(in crate::app) fn confirm_registration_import(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only
            || self.registration.execution.is_some()
            || self.registration.import_saving
            || !matches!(self.modal, Modal::RegistrationImport)
        {
            return;
        }
        let Some(draft) = &self.registration.import_draft else {
            return;
        };
        let source = draft.source.clone();
        let rows = draft.rows.clone();
        let rules = self.registration.import_rules;
        let batch_name = self
            .registration
            .import_batch_name
            .read(cx)
            .value()
            .to_string();
        let paths = self.book.paths().clone();
        self.registration.import_saving = true;
        self.registration.loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let existing = paths
                        .registration_emails()
                        .map_err(|_| "无法读取已有邮箱")?;
                    let prepared = rv_registration::import::prepare(rows, rules, &existing)?;
                    let output = rv_registration::import::write_prepared(&source, &prepared)?;
                    let batch_id =
                        match paths.import_registration_email_batch(&batch_name, &prepared) {
                            Ok(id) => id,
                            Err(_) => {
                                let _ = std::fs::remove_file(&output);
                                return Err("无法保存导入记录".to_owned());
                            }
                        };
                    let saved = paths
                        .registration_emails()
                        .map_err(|_| "导入已保存，请刷新邮箱清单")?;
                    let batches = paths
                        .registration_email_batches()
                        .map_err(|_| "导入已保存，请刷新批次清单")?;
                    Ok::<_, String>((saved, output, batch_id, batches))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.registration.import_saving = false;
                this.registration.loading = false;
                match result {
                    Ok((rows, output, batch_id, batches)) => {
                        this.registration.emails = rows;
                        this.registration.import_batches = batches;
                        this.select_registration_import_batch(&batch_id, cx);
                        let count = this.registration.visible_email_indices.len();
                        this.set_status(
                            format!(
                                "已导入批次，共 {count} 个邮箱；明文文件：{}",
                                output.display()
                            ),
                            cx,
                        );
                        this.registration.error = None;
                        this.close_modal(cx);
                    }
                    Err(error) => this.set_error_status(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
