//! Offer controls use native forms and the shared asynchronous business executor.
use super::*;
use gpui_component::input::InputState;
impl AddressBookApp {
    fn can_change_chat_offer(
        &self,
        conversation: &str,
        message: &str,
        action: OfferAction,
    ) -> bool {
        if self.read_only || self.chat.notifications_open || self.chat.offer_busy.contains(message)
        {
            return false;
        }
        let Some(c) = self.chat.selected().filter(|c| c.id == conversation) else {
            return false;
        };
        if !self
            .chat
            .accounts
            .iter()
            .any(|a| a.id == c.app_id && a.can_send)
        {
            return false;
        }
        self.chat
            .thread
            .messages
            .iter()
            .find(|m| m.id == message)
            .and_then(|m| offer_details(m, c))
            .is_some_and(|offer| offer.actions.contains(&action))
    }
    pub(super) fn chat_offer_action(
        &mut self,
        conversation: &str,
        message: &str,
        action: OfferAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_chat_window(window)
            || !self.can_change_chat_offer(conversation, message, action)
        {
            return;
        }
        match action {
            OfferAction::Accept => self.submit_chat_offer(
                conversation.to_owned(),
                message.to_owned(),
                OfferMutation::Accept,
                cx,
            ),
            OfferAction::Reject => self.submit_chat_offer(
                conversation.to_owned(),
                message.to_owned(),
                OfferMutation::Reject,
                cx,
            ),
            OfferAction::Counter => {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入还价金额"));
                input.update(cx, |input, cx| input.focus(window, cx));
                let previous = self
                    .chat
                    .offer_counter
                    .take()
                    .map(|(_, message, _)| message);
                self.chat.offer_counter =
                    Some((conversation.to_owned(), message.to_owned(), input));
                if let Some(previous) = previous {
                    self.remeasure_chat_offer(&previous, cx);
                }
                self.remeasure_chat_offer(message, cx);
                cx.notify();
            }
            OfferAction::BuyNow => {} // Checkout is not an offer mutation.
        }
    }
    pub(super) fn cancel_chat_counter(
        &mut self,
        conversation: &str,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        if self
            .chat
            .offer_counter
            .as_ref()
            .is_some_and(|(c, m, _)| c == conversation && m == message)
        {
            self.chat.offer_counter = None;
            self.remeasure_chat_offer(message, cx);
            cx.notify();
        }
    }
    pub(super) fn submit_chat_counter(
        &mut self,
        conversation: &str,
        message: &str,
        amount: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_chat_offer(conversation, message, OfferAction::Counter) {
            return;
        }
        match normalize_offer_amount(&amount) {
            Ok(amount) => {
                self.chat.offer_counter = None;
                self.remeasure_chat_offer(message, cx);
                self.submit_chat_offer(
                    conversation.to_owned(),
                    message.to_owned(),
                    OfferMutation::Counter(amount),
                    cx,
                );
            }
            Err(error) => self.chat_error(error, cx),
        }
    }
    fn remeasure_chat_offer(&mut self, message: &str, cx: &mut Context<Self>) {
        if let Some(index) = self
            .chat
            .thread
            .messages
            .iter()
            .position(|m| m.id == message)
        {
            self.chat.scroll.update(cx, |scroll, cx| {
                scroll.remeasure_items(index..index + 1, cx)
            });
        }
    }
    fn submit_chat_offer(
        &mut self,
        conversation: String,
        message: String,
        mutation: OfferMutation,
        cx: &mut Context<Self>,
    ) {
        let Some(app) = self
            .chat
            .selected()
            .filter(|c| c.id == conversation)
            .map(|c| c.app_id.clone())
        else {
            return;
        };
        let action = match &mutation {
            OfferMutation::Accept => OfferAction::Accept,
            OfferMutation::Reject => OfferAction::Reject,
            OfferMutation::Counter(_) => OfferAction::Counter,
        };
        if !self.can_change_chat_offer(&conversation, &message, action) {
            return;
        }
        self.chat.offer_busy.insert(message.clone());
        cx.notify();
        let paths = self.book.paths().clone();
        let label = mutation.label();
        cx.spawn(async move |this, cx| {
            let result =
                apply_offer(paths, app, conversation.clone(), message.clone(), mutation).await;
            let _ = this.update(cx, |this, cx| {
                this.chat.offer_busy.remove(&message);
                if this.chat.selected.as_deref() == Some(conversation.as_str()) {
                    this.reload_chat_thread(cx);
                }
                this.reload_chat_data([false, true, false], false, cx);
                match result {
                    Ok(OfferSubmission::Submitted) => this.set_status(format!("{label}已提交"), cx),
                    Ok(OfferSubmission::Recovering) => {},
                    Err(error) => this.chat_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
