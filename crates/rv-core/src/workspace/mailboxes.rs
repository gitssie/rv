//! Locally managed OAuth mailboxes used for explicit verification-code reads.
use super::WorkspaceStore;
use crate::StoreError;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct MailboxAccount {
    pub id: String,
    pub email: String,
    pub password: String,
    pub client_id: String,
    pub refresh_token: String,
    pub recovery_email: String,
    pub recovery_password: String,
}

impl std::fmt::Debug for MailboxAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailboxAccount")
            .field("id", &self.id)
            .field("email", &self.email)
            .field("credentials", &"[redacted]")
            .finish()
    }
}

#[derive(Clone)]
pub struct MailboxImport {
    pub email: String,
    pub password: String,
    pub client_id: String,
    pub refresh_token: String,
    pub recovery: Option<(String, String)>,
}

/// One four/six-part credential record per nonempty line. Errors never include input.
pub fn parse_mailbox_import(text: &str) -> Result<Vec<MailboxImport>, StoreError> {
    let mut imports = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (index, line) in text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
    {
        let fields: Vec<_> = line.split("----").collect();
        if !matches!(fields.len(), 4 | 6)
            || fields[0].trim().is_empty()
            || fields[2].trim().is_empty()
            || fields[3].is_empty()
            || (fields.len() == 6 && (!fields[4].contains('@') || fields[5].is_empty()))
        {
            return Err(StoreError::Invalid(format!(
                "第 {} 行格式不正确，请使用四段或六段邮箱资料",
                index + 1
            )));
        }
        let email = fields[0].trim().to_owned();
        if !seen.insert(email.to_ascii_lowercase()) {
            return Err(StoreError::Invalid(format!("第 {} 行邮箱重复", index + 1)));
        }
        imports.push(MailboxImport {
            email,
            password: fields[1].to_owned(),
            client_id: fields[2].trim().to_owned(),
            refresh_token: fields[3].to_owned(),
            recovery: (fields.len() == 6)
                .then(|| (fields[4].trim().to_owned(), fields[5].to_owned())),
        });
    }
    if imports.is_empty() || imports.len() > 1000 {
        return Err(StoreError::Invalid("请粘贴 1 至 1000 行邮箱资料".into()));
    }
    Ok(imports)
}

impl WorkspaceStore {
    pub fn mailbox_accounts(&self) -> Result<Vec<MailboxAccount>, StoreError> {
        let mut query = self
            .db
            .prepare("SELECT id,email,password,client_id,refresh_token,recovery_email,recovery_password FROM mailbox_accounts")?;
        let rows = query.query_map([], mailbox_from_row)?;
        let mut accounts: Vec<MailboxAccount> = rows.collect::<Result<_, _>>()?;
        accounts.sort_by_key(|account| account.email.to_ascii_lowercase());
        Ok(accounts)
    }

    pub fn save_mailbox_account(
        &mut self,
        email: &str,
        password: &str,
        client_id: &str,
        refresh_token: &str,
    ) -> Result<MailboxAccount, StoreError> {
        self.save_mailbox_with_recovery(email, password, client_id, refresh_token, None)
    }

    pub fn save_mailbox_with_recovery(
        &mut self,
        email: &str,
        password: &str,
        client_id: &str,
        refresh_token: &str,
        recovery: Option<(&str, &str)>,
    ) -> Result<MailboxAccount, StoreError> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let account = save_mailbox_on(&tx, email, password, client_id, refresh_token, recovery)?;
        tx.commit()?;
        Ok(account)
    }

    pub fn import_mailbox_accounts(
        &mut self,
        imports: &[MailboxImport],
    ) -> Result<Vec<MailboxAccount>, StoreError> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut accounts = Vec::new();
        for item in imports {
            accounts.push(save_mailbox_on(
                &tx,
                &item.email,
                &item.password,
                &item.client_id,
                &item.refresh_token,
                item.recovery.as_ref().map(|v| (v.0.as_str(), v.1.as_str())),
            )?);
        }
        tx.commit()?;
        Ok(accounts)
    }

    pub fn mailbox_account(&self, id: &str) -> Result<Option<MailboxAccount>, StoreError> {
        self.db
            .query_row(
                "SELECT id,email,password,client_id,refresh_token,recovery_email,recovery_password FROM mailbox_accounts WHERE id=?1",
                [id],
                mailbox_from_row,
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn delete_mailbox_account(&mut self, id: &str) -> Result<bool, StoreError> {
        Ok(self
            .db
            .execute("DELETE FROM mailbox_accounts WHERE id=?1", [id])?
            > 0)
    }

    /// A late refresh must never overwrite a newly imported credential or recreate a deleted mailbox.
    pub fn rotate_mailbox_refresh_token(
        &mut self,
        id: &str,
        client_id: &str,
        expected: &str,
        next: &str,
    ) -> Result<(), StoreError> {
        if next.is_empty() || next.len() > 65536 {
            return Err(StoreError::Invalid("邮箱授权资料无效".into()));
        }
        let changed = self.db.execute(
            "UPDATE mailbox_accounts SET refresh_token=?3 WHERE id=?1 AND refresh_token=?2 AND client_id=?4",
            params![id, expected, next, client_id],
        )?;
        if changed != 1 {
            return Err(StoreError::Conflict);
        }
        Ok(())
    }
}

fn save_mailbox_on(
    db: &rusqlite::Connection,
    email: &str,
    password: &str,
    client_id: &str,
    refresh_token: &str,
    recovery: Option<(&str, &str)>,
) -> Result<MailboxAccount, StoreError> {
    let email = email.trim();
    let client_id = client_id.trim();
    if !email.contains('@')
        || email.len() > 320
        || email
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        || password.len() > 4096
        || client_id.is_empty()
        || client_id.len() > 512
        || refresh_token.is_empty()
        || refresh_token.len() > 65536
        || recovery.is_some_and(|(email, password)| {
            email.len() > 320 || password.len() > 4096 || !email.contains('@')
        })
    {
        return Err(StoreError::Invalid(
            "邮箱 OAuth 资料不完整或格式无效".into(),
        ));
    }
    let existing_id = db
        .query_row(
            "SELECT id FROM mailbox_accounts WHERE email=?1 COLLATE NOCASE LIMIT 1",
            [email],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let account = MailboxAccount {
        id: existing_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        email: email.to_owned(),
        password: password.to_owned(),
        client_id: client_id.to_owned(),
        refresh_token: refresh_token.to_owned(),
        recovery_email: recovery.map(|v| v.0.to_owned()).unwrap_or_default(),
        recovery_password: recovery.map(|v| v.1.to_owned()).unwrap_or_default(),
    };
    db.execute(
        "INSERT INTO mailbox_accounts(id,email,password,client_id,refresh_token) \
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET \
             email=excluded.email,password=excluded.password,client_id=excluded.client_id, \
             refresh_token=excluded.refresh_token",
        params![
            account.id,
            account.email,
            account.password,
            account.client_id,
            account.refresh_token
        ],
    )?;
    if recovery.is_some() {
        db.execute(
            "UPDATE mailbox_accounts SET recovery_email=?2,recovery_password=?3 WHERE id=?1",
            params![
                account.id,
                account.recovery_email,
                account.recovery_password
            ],
        )?;
    }
    db.query_row("SELECT id,email,password,client_id,refresh_token,recovery_email,recovery_password FROM mailbox_accounts WHERE id=?1", [&account.id], mailbox_from_row).map_err(Into::into)
}

fn mailbox_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MailboxAccount> {
    Ok(MailboxAccount {
        id: row.get(0)?,
        email: row.get(1)?,
        password: row.get(2)?,
        client_id: row.get(3)?,
        refresh_token: row.get(4)?,
        recovery_email: row.get(5)?,
        recovery_password: row.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_import_preserves_recovery_and_rolls_back_invalid_batches() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::StorePaths::in_dir(dir.path().into());
        let mut store = WorkspaceStore::open(&paths).unwrap();
        let imports = parse_mailbox_import("\nmail@example.test---- pw ----client----refresh----backup@example.test---- backup \nsecond@example.test----pw----client----token\n").unwrap();
        assert_eq!(imports[0].password, " pw ");
        assert_eq!(imports[0].recovery.as_ref().unwrap().1, " backup ");
        let saved = store.import_mailbox_accounts(&imports).unwrap();
        let id = saved[0].id.clone();
        assert_eq!(saved[0].recovery_email, "backup@example.test");
        let updates =
            parse_mailbox_import("MAIL@example.test----new-password----client----next").unwrap();
        assert_eq!(store.import_mailbox_accounts(&updates).unwrap()[0].id, id);
        drop(store);
        let mut store = WorkspaceStore::open(&paths).unwrap();
        assert_eq!(
            store
                .mailbox_account(&id)
                .unwrap()
                .unwrap()
                .recovery_password,
            " backup "
        );
        let invalid = parse_mailbox_import(
            "third@example.test----pw----client----token\ninvalid----pw----client----token",
        )
        .unwrap();
        assert!(store.import_mailbox_accounts(&invalid).is_err());
        assert_eq!(store.mailbox_accounts().unwrap().len(), 2);
        assert!(
            parse_mailbox_import(
                "one@example.test----p----c----r\nONE@example.test----p----c----r"
            )
            .is_err()
        );
        assert!(parse_mailbox_import("one@example.test----p----c----r----extra").is_err());
        assert!(parse_mailbox_import(" ").is_err());
    }

    #[test]
    fn token_rotation_cannot_overwrite_reimports_or_resurrect_deleted_mailboxes() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            WorkspaceStore::open(&crate::StorePaths::in_dir(dir.path().into())).unwrap();
        let account = store
            .save_mailbox_account("mail@example.test", "pw", "client", "first")
            .unwrap();
        store
            .rotate_mailbox_refresh_token(&account.id, "client", "first", "second")
            .unwrap();
        assert!(
            store
                .rotate_mailbox_refresh_token(&account.id, "client", "first", "late")
                .is_err()
        );
        store
            .save_mailbox_account("mail@example.test", "pw", "new-client", "second")
            .unwrap();
        assert!(
            store
                .rotate_mailbox_refresh_token(&account.id, "client", "second", "late")
                .is_err()
        );
        store.delete_mailbox_account(&account.id).unwrap();
        assert!(
            store
                .rotate_mailbox_refresh_token(&account.id, "new-client", "second", "late")
                .is_err()
        );
        assert!(store.mailbox_accounts().unwrap().is_empty());
    }

    #[test]
    fn mailbox_credentials_are_plaintext_and_resaves_replace_the_same_account() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::StorePaths::in_dir(dir.path().into());
        let mut store = WorkspaceStore::open(&paths).unwrap();

        let saved = store
            .save_mailbox_account(
                "mail@example.test",
                "test-password",
                "test-client",
                "test-refresh-token",
            )
            .unwrap();
        assert_eq!(saved.password, "test-password");

        let stored: (String, String, String, String) = store
            .db
            .query_row(
                "SELECT email,password,client_id,refresh_token FROM mailbox_accounts WHERE id=?1",
                [&saved.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            stored,
            (
                "mail@example.test".into(),
                "test-password".into(),
                "test-client".into(),
                "test-refresh-token".into()
            )
        );

        let updated = store
            .save_mailbox_account(
                "MAIL@example.test",
                "new-password",
                "new-client",
                "new-refresh-token",
            )
            .unwrap();
        assert_eq!(updated.id, saved.id);
        assert_eq!(store.mailbox_accounts().unwrap().len(), 1);
        assert_eq!(
            store.mailbox_account(&saved.id).unwrap().unwrap().password,
            "new-password"
        );
    }
}
