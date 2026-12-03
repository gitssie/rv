//! Pick/preview an image, persist outbox intent, then kick the async sender.
use super::*;
use std::sync::Arc;
#[derive(Clone)]
pub(super) struct ImageDraft {
    pub image: rv_business::chat::images::PreparedImage,
    pub preview: Arc<Image>,
}
impl AddressBookApp {
    fn can_send_chat_image(&self, c: &Conversation) -> bool {
        !self.read_only
            && !self.chat.notifications_open
            && c.allow_reply == Some(true)
            && self
                .chat
                .accounts
                .iter()
                .any(|a| a.id == c.app_id && a.can_send)
            && strategy(&c.bundle).is_some_and(|plugin| plugin.capabilities().upload)
    }
    pub(super) fn pick_chat_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self
            .chat
            .selected()
            .cloned()
            .filter(|c| self.can_send_chat_image(c))
        else {
            return;
        };
        if self.chat.image_preparing {
            return;
        }
        self.chat.image_preparing = true;
        cx.notify();
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择聊天图片".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    let path = paths[0].clone();
                    cx.background_executor()
                        .spawn(async move { rv_business::chat::images::prepare(&path).map(Some) })
                        .await
                }
                Ok(Ok(_)) => Ok(None),
                _ => Err("无法打开图片选择器".to_string()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.chat.image_preparing = false;
                if !this.is_chat_window(window)
                    || this.chat.selected.as_ref() != Some(&c.id)
                    || !this.can_send_chat_image(&c)
                {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Some(image)) => {
                        let preview =
                            Arc::new(Image::from_bytes(ImageFormat::Jpeg, image.bytes().to_vec()));
                        this.chat
                            .image_drafts
                            .insert(c.id.clone(), ImageDraft { image, preview });
                        this.chat
                            .composer
                            .update(cx, |input, cx| input.focus(window, cx));
                    }
                    Ok(None) => {}
                    Err(error) => this.chat_error(error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(super) fn remove_chat_image(
        &mut self,
        conversation: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chat.image_drafts.remove(conversation);
        if self.chat.selected.as_deref() == Some(conversation) && self.is_chat_window(window) {
            self.chat
                .composer
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }
    pub(super) fn send_chat_image(
        &mut self,
        c: &Conversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(draft) = self.chat.image_drafts.get(&c.id).cloned() else {
            return false;
        };
        if !self.can_send_chat_image(c) || self.chat.image_preparing {
            return true;
        }
        let text = self.chat.composer.read(cx).value().to_string();
        match rv_business::chat::images::queue_with_text(
            self.book.paths(),
            &c.app_id,
            &c.id,
            &draft.image,
            &text,
        ) {
            Ok(_) => {
                self.chat.image_drafts.remove(&c.id);
                self.chat.clear_composer = Some((c.id.clone(), text));
                self.apply_chat_input_result(window, cx);
                self.reload_chat_thread(cx);
                self.run_chat_sync(
                    c.app_id.clone(),
                    ChatSync::SendPending(c.id.clone()),
                    false,
                    cx,
                );
            }
            Err(error) => self.chat_error(error, cx),
        }
        cx.notify();
        true
    }
}
