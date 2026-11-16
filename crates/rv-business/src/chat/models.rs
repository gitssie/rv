use rv_core::workspace::AppId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatImage {
    pub url: String,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub bytes: Option<Vec<u8>>,
}
impl ChatImage {
    pub fn from_url(url: Option<&str>) -> Option<Self> {
        url.filter(|s| !s.is_empty()).map(|s| Self {
            url: s.into(),
            path: None,
            bytes: None,
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextItem {
    pub remote_id: String,
    pub title: String,
    pub price: Option<String>,
    pub image: Option<ChatImage>,
    pub payload: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub app_id: AppId,
    pub remote_id: String,
    pub title: String,
    pub account: String,
    pub bundle: String,
    pub avatar: Option<ChatImage>,
    pub preview: String,
    pub updated_at: i64,
    pub unread: bool,
    pub allow_reply: Option<bool>,
    pub kind: String,
    pub items: Vec<ContextItem>,
    pub payload: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub remote_id: Option<String>,
    pub outgoing: bool,
    pub sender_id: String,
    pub created_at: i64,
    pub kind: String,
    pub body: String,
    pub status: String,
    pub images: Vec<ChatImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<super::translation::Translation>,
    pub payload: Value,
}
#[derive(Clone, Debug)]
pub struct Participant {
    pub remote_id: String,
    pub name: String,
    pub username: Option<String>,
    pub avatar: Option<ChatImage>,
    pub country_code: Option<String>,
    pub language: Option<String>,
    pub payload: Value,
}
#[derive(Clone, Debug)]
pub struct ChatAccount {
    pub id: AppId,
    pub product: Option<crate::data::BusinessRow>,
    pub title: String,
    pub bundle: String,
    pub has_auth: bool,
    pub avatar: Option<ChatImage>,
    pub unread: Option<usize>,
    pub notification_unread: Option<usize>,
    pub can_send: bool,
    pub session_status: String,
    pub market: String,
}
/// Store activity order is independent of unread counts and selection state.
pub fn account_order(accounts:&[ChatAccount],conversations:&[Conversation])->Vec<usize> {
    let mut activity=std::collections::HashMap::<&AppId,i64>::new();
    for conversation in conversations {
        activity.entry(&conversation.app_id).and_modify(|at|*at=(*at).max(conversation.updated_at)).or_insert(conversation.updated_at);
    }
    let rank=|account:&ChatAccount|match activity.get(&account.id) {
        Some(at)=>(2,*at),
        None=>account.product.as_ref().map(|product|(1,product.fetched_at)).unwrap_or((0,0)),
    };
    let mut rows=(0..accounts.len()).collect::<Vec<_>>();
    rows.sort_by(|a,b|rank(&accounts[*b]).cmp(&rank(&accounts[*a]))
        .then_with(||accounts[*a].title.cmp(&accounts[*b].title))
        .then_with(||accounts[*a].id.as_str().cmp(accounts[*b].id.as_str())));
    rows
}
#[derive(Clone, Debug, Default)]
pub struct Thread {
    pub messages: Vec<Message>,
    pub pending: Vec<Message>,
    pub customer: Option<Customer>,
}
pub fn local_images(
    paths: &rv_core::StorePaths,
    conversations: &mut [Conversation],
    thread: &mut Thread,
) {
    images(conversations, thread, |image| {
        if image.bytes.is_none() {
            image.path = crate::assets::cached(paths, &image.url)
        }
    });
    for conversation in conversations {
        if let Some(avatar) = &mut conversation.avatar {
            avatar.path = crate::assets::cached_avatar(paths, &avatar.url);
        }
    }
}

fn images(
    conversations: &mut [Conversation],
    thread: &mut Thread,
    mut f: impl FnMut(&mut ChatImage),
) {
    for conversation in conversations {
        if let Some(image) = &mut conversation.avatar {
            f(image);
        }
        for item in &mut conversation.items {
            if let Some(image) = &mut item.image {
                f(image);
            }
        }
    }
    for message in thread.messages.iter_mut().chain(&mut thread.pending) {
        for image in &mut message.images {
            f(image);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Customer {
    pub id: String,
    pub location: Option<String>,
    pub last_logged_in_at: Option<i64>,
    pub profile_loaded_at: Option<i64>,
    pub name: String,
    pub country_code: Option<String>,
    pub language: Option<String>,
    pub language_source: Option<String>,
    pub tags: Vec<String>,
    pub note: String,
}
