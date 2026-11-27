//! Mailbox credentials are imported once and resolved by ID only on background work.
use rv_core::{
    StorePaths,
    workspace::{WorkspaceStore, parse_mailbox_import},
};
use rv_session::mailbox::{MailMessage, RefreshTokenSink};

#[derive(Clone)]
pub(super) struct MailboxSummary {
    pub id: String,
    pub email: String,
}

pub(super) enum Request {
    Load,
    Import(String),
    Delete(String),
    Fetch(String),
}

pub(super) struct Outcome {
    pub accounts: Option<Vec<MailboxSummary>>,
    pub selected: Option<String>,
    pub mail: Option<MailMessage>,
    pub imported: usize,
    pub message: String,
}

fn accounts(store: &WorkspaceStore) -> Result<Vec<MailboxSummary>, String> {
    store
        .mailbox_accounts()
        .map(|accounts| {
            accounts
                .into_iter()
                .map(|a| MailboxSummary {
                    id: a.id,
                    email: a.email,
                })
                .collect()
        })
        .map_err(|_| "邮箱列表加载失败，请重试".into())
}

pub(super) fn run(paths: Option<StorePaths>, request: Request) -> Result<Outcome, String> {
    let paths = paths.ok_or("邮箱列表暂时不可用，请重试")?;
    let mut store = WorkspaceStore::open(&paths).map_err(|_| "邮箱数据库暂时不可用，请重试")?;
    let mut outcome = Outcome {
        accounts: None,
        selected: None,
        mail: None,
        imported: 0,
        message: String::new(),
    };
    match request {
        Request::Load => outcome.accounts = Some(accounts(&store)?),
        Request::Import(text) => {
            let imports = parse_mailbox_import(&text).map_err(|e| e.to_string())?;
            for (index, mailbox) in imports.iter().enumerate() {
                rv_session::mailbox::validate_credentials(
                    &mailbox.email,
                    &mailbox.client_id,
                    &mailbox.refresh_token,
                )
                .map_err(|_| {
                    format!("第 {} 行邮箱资料不完整、格式无效或服务暂不支持", index + 1)
                })?;
            }
            let saved = store
                .import_mailbox_accounts(&imports)
                .map_err(|_| "邮箱保存失败，未导入任何记录，请重试")?;
            outcome.selected = saved.first().map(|account| account.id.clone());
            outcome.imported = saved.len();
            outcome.message = format!("已保存 {} 个邮箱，以后可直接选择获取邮件", saved.len());
            outcome.accounts = Some(accounts(&store)?);
        }
        Request::Delete(id) => {
            store
                .delete_mailbox_account(&id)
                .map_err(|_| "邮箱删除失败，请重试")?;
            outcome.accounts = Some(accounts(&store)?);
            outcome.message = "邮箱已删除".into();
        }
        Request::Fetch(id) => {
            let mailbox = store
                .mailbox_account(&id)
                .map_err(|_| "读取邮箱资料失败")?
                .ok_or("邮箱记录已删除，请刷新列表")?;
            // Drop the read connection before network I/O and token-save callbacks.
            drop(store);
            let refresh_client = mailbox.client_id.clone();
            let sink: RefreshTokenSink = std::sync::Arc::new(move |expected, next| {
                WorkspaceStore::open(&paths)
                    .and_then(|mut s| {
                        s.rotate_mailbox_refresh_token(&id, &refresh_client, expected, next)
                    })
                    .map_err(|_| "邮箱授权更新保存失败，请刷新邮箱列表后重试".into())
            });
            outcome.mail = rv_session::mailbox::read_latest_message_blocking(
                &mailbox.email,
                &mailbox.client_id,
                &mailbox.refresh_token,
                Some(sink),
            )
            .map_err(|error| error.message().to_owned())?;
            outcome.message = match &outcome.mail {
                Some(mail) if mail.code.is_some() => "邮件和验证码已获取",
                Some(_) => "邮件已获取，最新邮件中未发现验证码",
                None => "收件箱暂无邮件",
            }
            .into();
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_once_reopens_saved_credentials_without_exposing_them_in_list() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let outcome=run(Some(paths.clone()),Request::Import("mail@outlook.com----password----00000000-0000-4000-8000-000000000001----token----backup@example.test----backup-password".into())).unwrap();
        assert_eq!(outcome.imported, 1);
        let id = outcome.selected.unwrap();
        let list = run(Some(paths.clone()), Request::Load)
            .unwrap()
            .accounts
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, id);
        let stored = WorkspaceStore::open(&paths)
            .unwrap()
            .mailbox_account(&id)
            .unwrap()
            .unwrap();
        assert_eq!(stored.recovery_email, "backup@example.test");
        assert_eq!(stored.recovery_password, "backup-password");
        run(Some(paths.clone()), Request::Delete(id)).unwrap();
        assert!(
            run(Some(paths), Request::Load)
                .unwrap()
                .accounts
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn invalid_batch_saves_nothing_and_errors_only_identify_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let error=run(Some(paths.clone()),Request::Import("good@outlook.com----private-password----00000000-0000-4000-8000-000000000001----private-token\nbad@outlook.com----private-password----bad-client----private-token".into())).err().unwrap();
        assert!(error.contains("第 2 行"));
        assert!(!error.contains("private"));
        assert!(
            WorkspaceStore::open(&paths)
                .unwrap()
                .mailbox_accounts()
                .unwrap()
                .is_empty()
        );
    }
}
