//! Local credential prefill; native workers still perform a fresh account preflight.
use super::*;
use rv_core::workspace::WorkspaceStore;
use rv_session::functions::apple_credentials::{
    changed_store_account_text, fill_text, password_operation, target_account,
};

#[derive(Clone, Default)]
pub(super) struct PasswordPrefill {
    account: Option<String>,
    generation: u64,
    // Track manual and saved defaults alike, only in the in-memory form.
    last_text: String,
}

impl SessionView {
    pub(super) fn prefill_apple_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = self
            .functions
            .selected
            .filter(|spec| password_operation(spec.id))
        else {
            return;
        };
        if self.functions.busy || self.functions.has_pending(spec) || self.view_only() {
            return;
        }
        let mut text = if spec.id == "cloud-login" {
            self.functions.cloud_password.read(cx).value().to_string()
        } else {
            self.functions.text.read(cx).value().to_string()
        };
        let target = target_account(spec, &text, self.functions.account_state.as_ref());
        // Incomplete edits cannot submit; retain the previous valid identity for later cleanup.
        if spec.id == "store-login" && target.is_none() {
            return;
        }
        let same_account = self.functions.password_prefill.account == target;
        if same_account {
            if spec.id != "store-login" || self.functions.password_prefill.last_text == text {
                return;
            }
            self.functions.password_prefill.last_text = text.clone();
            if parse_operation(spec, &text)
                .ok()
                .is_some_and(|p| p.params["password"].as_str().is_some_and(|p| !p.is_empty()))
            {
                return;
            }
            // A same-account edit with an empty password restarts the debounce as well.
        }
        if !same_account && self.functions.password_prefill.account.is_some() {
            if spec.id == "store-login" {
                if let Some(cleaned) =
                    changed_store_account_text(&text, &self.functions.password_prefill.last_text)
                {
                    text = cleaned;
                    self.functions
                        .text
                        .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                }
            } else {
                // A fixed-account form must never retain another account's manual or saved password.
                text.clear();
                if spec.id == "cloud-login" {
                    self.functions
                        .cloud_password
                        .update(cx, |input, cx| input.set_value("", window, cx));
                } else {
                    self.functions
                        .text
                        .update(cx, |input, cx| input.set_value("", window, cx));
                }
            }
        }
        let state = &mut self.functions.password_prefill;
        state.generation = state.generation.wrapping_add(1);
        state.account = target.clone();
        state.last_text = text.clone();
        let generation = state.generation;
        if spec.id != "store-login" {
            self.functions.expected_account = target.clone();
        }
        let Some(account_id) = target else {
            return;
        };
        let Some(paths) = self.store_paths.clone() else {
            return;
        };
        let input = self.functions.text.clone();
        cx.spawn(async move |this, cx| {
            if spec.id == "store-login" {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                if !this
                    .update(cx, |this, _| {
                        this.functions.text == input
                            && this.functions.password_prefill.generation == generation
                    })
                    .unwrap_or(false)
                {
                    return;
                }
            }
            let lookup_id = account_id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    WorkspaceStore::open(&paths).and_then(|store| store.apple_account(&lookup_id))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let state = &this.functions.password_prefill;
                if this.functions.selected.is_none_or(|s| s.id != spec.id)
                    || this.functions.text != input
                    || state.generation != generation
                    || state.account.as_deref() != Some(account_id.as_str())
                    || this.functions.busy
                    || this.functions.has_pending(spec)
                    || this.view_only()
                {
                    return;
                }
                let current = if spec.id == "cloud-login" {
                    this.functions.cloud_password.read(cx).value().to_string()
                } else {
                    this.functions.text.read(cx).value().to_string()
                };
                if (spec.id != "store-login" && current != text)
                    || target_account(spec, &current, this.functions.account_state.as_ref())
                        .as_deref()
                        != Some(account_id.as_str())
                {
                    return;
                }
                match result {
                    Ok(Some(account)) => {
                        if let Some(value) = fill_text(spec, &current, &account) {
                            this.functions.password_prefill.last_text = value.clone();
                            if spec.id == "cloud-login" {
                                this.functions
                                    .cloud_password
                                    .update(cx, |input, cx| input.set_value(value, window, cx));
                            } else {
                                this.functions
                                    .text
                                    .update(cx, |input, cx| input.set_value(value, window, cx));
                            }
                            cx.notify();
                        }
                    }
                    Ok(None) => (),
                    Err(_) => {
                        this.functions.password_prefill.account = None;
                        this.functions.message =
                            "读取 Apple ID 密码失败，请重新打开此功能或手动填写".into();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}
