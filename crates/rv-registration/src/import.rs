//! Plain mailbox/URL lines and legacy Markdown; validate all rows before writing.
use rv_core::registration::{CredentialRules, Email, PasswordStyle};
use std::collections::HashSet;

pub fn emails(text: &str) -> Result<Vec<Email>, String> {
    if text.len() > 2 * 1024 * 1024 {
        return Err("邮箱清单超过 2 MiB".into());
    }
    let text = text.trim_start_matches('\u{feff}');
    let plain = text
        .lines()
        .any(|line| inline_parts(line.trim()).is_some_and(|(address, _)| !address.contains("://")));
    let mut rows = Vec::new();
    if plain {
        for (index, line) in text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
        {
            let (address, code_url) = inline_parts(line.trim())
                .ok_or_else(|| format!("第 {} 行格式无效，需要 邮箱----取码链接", index + 1))?;
            rows.push(Email {
                id: uuid::Uuid::new_v4().to_string(),
                email: address.trim().into(),
                username: String::new(),
                password: None,
                rules: Default::default(),
                code_url: code_url.trim().into(),
                imported_status: "待注册".into(),
            });
        }
    } else {
        let mut current: Option<Email> = None;
        for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
            let heading = line.trim_start_matches('#').trim();
            let address = heading.split_whitespace().last().unwrap_or("");
            if address.contains('@') && !address.contains("http") {
                if let Some(row) = current.take() {
                    rows.push(row);
                }
                current = Some(Email {
                    id: uuid::Uuid::new_v4().to_string(),
                    email: address.to_owned(),
                    username: String::new(),
                    password: None,
                    rules: Default::default(),
                    code_url: String::new(),
                    imported_status: "待注册".into(),
                });
            } else if let Some(row) = current.as_mut() {
                if line.starts_with("https://") || line.starts_with("http://") {
                    row.code_url = line.into();
                } else if let Some(v) = line
                    .strip_prefix("用户名：")
                    .or_else(|| line.strip_prefix("用户名:"))
                {
                    row.username = v.trim().into();
                } else if let Some(value) = line
                    .strip_prefix("密码：")
                    .or_else(|| line.strip_prefix("密码:"))
                {
                    row.password = Some(value.trim())
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned);
                } else if let Some(v) = line
                    .strip_prefix("状态：")
                    .or_else(|| line.strip_prefix("状态:"))
                {
                    row.imported_status = v.trim().into();
                }
            }
        }
        if let Some(row) = current {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Err("未识别到邮箱清单，请使用 邮箱----取码链接 或 Markdown 邮箱格式".into());
    }
    let mut seen = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        let name = &row.username;
        let valid_name = name.is_empty() || valid_username(name);
        let valid_url = url::Url::parse(&row.code_url).ok().is_some_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        });
        if !valid_address(&row.email)
            || !valid_name
            || row
                .password
                .as_deref()
                .is_some_and(|value| !valid_password(value))
            || row.code_url.is_empty()
            || !valid_url
            || row.code_url.chars().any(char::is_whitespace)
        {
            return Err(format!(
                "第 {} 项资料不完整：需要有效邮箱与取码链接；用户名可留空自动生成，或使用小写昵称加 2～4 位数字",
                i + 1
            ));
        }
        if !seen.insert(row.email.to_lowercase()) {
            return Err(format!("第 {} 项邮箱重复", i + 1));
        }
    }
    Ok(rows)
}

fn inline_parts(line: &str) -> Option<(&str, &str)> {
    let index = [line.find("----https://"), line.find("----http://")]
        .into_iter()
        .flatten()
        .min()?;
    Some((&line[..index], &line[index + 4..]))
}
fn valid_address(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    address.len() <= 320
        && !local.is_empty()
        && local.len() <= 64
        && local.is_ascii()
        && !address.chars().any(|c| c.is_whitespace() || c.is_control())
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && !local.contains("://")
        && domain.contains('.')
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

fn valid_username(name: &str) -> bool {
    if !(3..=20).contains(&name.len()) || !name.is_ascii() {
        return false;
    }
    let split = name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    split > 0
        && (2..=4).contains(&(name.len() - split))
        && name[..split].bytes().all(|c| c.is_ascii_lowercase())
}
fn valid_password(value: &str) -> bool {
    value.len() == 8
        && value.bytes().all(|c| c.is_ascii_alphanumeric())
        && value.bytes().any(|c| c.is_ascii_alphabetic())
        && value.bytes().any(|c| c.is_ascii_digit())
}
// UUID v4 uses the OS CSPRNG. Rejection sampling avoids modulo bias.
fn random_index(size: usize) -> usize {
    let ceiling = 256 / size * size;
    loop {
        let value = uuid::Uuid::new_v4().as_bytes()[0] as usize;
        if value < ceiling {
            return value % size;
        }
    }
}
fn nickname(digits: u8) -> String {
    const FIRST: [&str; 8] = [
        "quiet", "silver", "mellow", "little", "sunny", "gentle", "bright", "soft",
    ];
    const LAST: [&str; 8] = [
        "willow", "cedar", "meadow", "otter", "fern", "maple", "finch", "birch",
    ];
    let mut value = format!(
        "{}{}",
        FIRST[random_index(FIRST.len())],
        LAST[random_index(LAST.len())]
    );
    for _ in 0..digits {
        value.push((b'0' + random_index(10) as u8) as char);
    }
    value
}
fn password(style: PasswordStyle) -> String {
    let alphabet: &[u8] = match style {
        PasswordStyle::Mixed => b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789",
        PasswordStyle::Lowercase => b"abcdefghijklmnopqrstuvwxyz0123456789",
    };
    loop {
        let value = (0..8)
            .map(|_| alphabet[random_index(alphabet.len())] as char)
            .collect::<String>();
        if valid_password(&value)
            && (style == PasswordStyle::Lowercase
                || value.bytes().any(|c| c.is_ascii_lowercase())
                    && value.bytes().any(|c| c.is_ascii_uppercase()))
        {
            return value;
        }
    }
}
/// Preprocess only missing values. Existing addresses retain their original data.
pub fn prepare(
    rows: Vec<Email>,
    rules: CredentialRules,
    existing: &[Email],
) -> Result<Vec<Email>, String> {
    prepare_with(rows, rules, existing, nickname)
}
fn prepare_with(
    mut rows: Vec<Email>,
    rules: CredentialRules,
    existing: &[Email],
    mut generate: impl FnMut(u8) -> String,
) -> Result<Vec<Email>, String> {
    if !rules.valid() {
        return Err("昵称数字位数仅支持 2、3、4 位".into());
    }
    let mut names = existing
        .iter()
        .map(|row| row.username.clone())
        .collect::<HashSet<_>>();
    for row in &rows {
        if !row.username.is_empty()
            && !existing
                .iter()
                .any(|saved| saved.email.eq_ignore_ascii_case(&row.email))
            && !names.insert(row.username.clone())
        {
            return Err("用户名重复，请检查清单中的既有用户名".into());
        }
    }
    for row in &mut rows {
        if let Some(saved) = existing
            .iter()
            .find(|saved| saved.email.eq_ignore_ascii_case(&row.email))
        {
            *row = saved.clone();
            continue;
        }
        row.rules = rules;
        if row.username.is_empty() {
            let generated = (0..256)
                .find_map(|_| {
                    let value = generate(rules.username_digits);
                    (!value.eq_ignore_ascii_case(row.email.split('@').next().unwrap_or(""))
                        && names.insert(value.clone()))
                    .then_some(value)
                })
                .ok_or("昵称生成空间不足，请拆分清单后重试")?;
            row.username = generated;
        } else {
            names.insert(row.username.clone());
        }
        if row.password.is_none() {
            row.password = Some(password(rules.password_style));
        }
    }
    Ok(rows)
}
/// User-readable processed file; credentials are deliberately plain text here.
pub fn write_prepared(
    source: &std::path::Path,
    rows: &[Email],
) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    let mut text = String::from("# 邮箱注册清单\n\n");
    for (index, row) in rows.iter().enumerate() {
        text.push_str(&format!(
            "## {}. {}\n\n{}\n\n用户名：{}\n",
            index + 1,
            row.email,
            row.code_url,
            row.username
        ));
        if let Some(value) = &row.password {
            text.push_str(&format!("密码：{value}\n"));
        }
        text.push_str(&format!("状态：{}\n\n", row.imported_status));
    }
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mailboxes");
    let mut path = source.with_file_name(format!("{stem}.processed.md"));
    loop {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                if file
                    .write_all(text.as_bytes())
                    .and_then(|_| file.sync_all())
                    .is_err()
                {
                    let _ = std::fs::remove_file(&path);
                    return Err("无法保存加工后的明文文件".into());
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                path = source.with_file_name(format!(
                    "{stem}.processed-{}.md",
                    uuid::Uuid::new_v4().simple()
                ));
            }
            Err(_) => return Err("无法在原文件目录保存加工结果".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blank_password_is_generated_and_later_explicit_names_are_reserved() {
        let text = "## first@example.com\nhttps://example.test/first\n密码：   \n## second@example.com\nhttps://example.test/second\n用户名：quietfern123";
        let rows = emails(text).unwrap();
        assert!(rows[0].password.is_none());
        let mut choices = ["quietfern123", "silverfinch321"].into_iter();
        let prepared = prepare_with(rows, CredentialRules::default(), &[], |_| {
            choices.next().unwrap().to_owned()
        })
        .unwrap();
        assert_eq!(prepared[0].username, "silverfinch321");
        assert_eq!(prepared[1].username, "quietfern123");
        assert!(
            prepared
                .iter()
                .all(|row| valid_password(row.password.as_deref().unwrap()))
        );
    }
    #[test]
    fn saved_credentials_survive_reload_and_reimport() {
        let dir = tempfile::tempdir().unwrap();
        let paths = rv_core::StorePaths::in_dir(dir.path().into());
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let input = "fixture@example.com----https://example.test/code";
        let rows = prepare(emails(input).unwrap(), CredentialRules::default(), &[]).unwrap();
        assert_eq!(paths.import_registration_emails(&rows).unwrap(), 1);
        let saved = paths.registration_emails().unwrap();
        assert_eq!(saved[0].username, rows[0].username);
        assert_eq!(saved[0].password, rows[0].password);
        let again = prepare(
            emails(input).unwrap(),
            CredentialRules {
                username_digits: 2,
                password_style: PasswordStyle::Lowercase,
            },
            &saved,
        )
        .unwrap();
        assert_eq!(paths.import_registration_emails(&again).unwrap(), 0);
        let reloaded = paths.registration_emails().unwrap();
        assert_eq!(reloaded[0].password, rows[0].password);
        assert!(reloaded[0].rules == rows[0].rules);
    }
    #[test]
    fn legacy_records_default_new_optional_fields() {
        let row:Email=serde_json::from_value(serde_json::json!({"id":"old","email":"fixture@example.com",
            "username":"maple1234","code_url":"https://example.test/code","imported_status":"待注册"})).unwrap();
        assert!(row.password.is_none());
        assert_eq!(row.rules.username_digits, 3);
    }
    #[test]
    fn prepares_selected_rules_and_keeps_existing_credentials() {
        for digits in [2, 3, 4] {
            for style in [PasswordStyle::Mixed, PasswordStyle::Lowercase] {
                let rules = CredentialRules {
                    username_digits: digits,
                    password_style: style,
                };
                let rows = prepare(
                    emails("fixture@example.com----https://example.test/code").unwrap(),
                    rules,
                    &[],
                )
                .unwrap();
                let row = &rows[0];
                let split = row.username.len() - digits as usize;
                assert!(
                    row.username[..split]
                        .bytes()
                        .all(|c| c.is_ascii_lowercase())
                );
                assert!(row.username[split..].bytes().all(|c| c.is_ascii_digit()));
                assert!(row.username.len() <= 20);
                let value = row.password.as_deref().unwrap();
                assert!(valid_password(value));
                if style == PasswordStyle::Lowercase {
                    assert!(!value.bytes().any(|c| c.is_ascii_uppercase()));
                } else {
                    assert!(value.bytes().any(|c| c.is_ascii_uppercase()));
                    assert!(value.bytes().any(|c| c.is_ascii_lowercase()));
                }
                let again = prepare(
                    emails("FIXTURE@example.com----https://example.test/new").unwrap(),
                    CredentialRules::default(),
                    &rows,
                )
                .unwrap();
                assert_eq!(again[0].username, row.username);
                assert_eq!(again[0].password, row.password);
                assert!(again[0].rules == row.rules);
            }
        }
    }
    #[test]
    fn processed_file_is_plain_readable_roundtrippable_and_non_destructive() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("list.txt");
        let input = "fixture@example.com----https://example.test/code?token=fixture";
        std::fs::write(&source, input).unwrap();
        let rows = prepare(emails(input).unwrap(), CredentialRules::default(), &[]).unwrap();
        let output = write_prepared(&source, &rows).unwrap();
        let text = std::fs::read_to_string(&output).unwrap();
        assert!(text.contains(&format!("用户名：{}", rows[0].username)));
        assert!(text.contains(&format!("密码：{}", rows[0].password.as_deref().unwrap())));
        let parsed = emails(&text).unwrap();
        assert_eq!(parsed[0].username, rows[0].username);
        assert_eq!(parsed[0].password, rows[0].password);
        assert_eq!(std::fs::read_to_string(&source).unwrap(), input);
        let second = write_prepared(&source, &rows).unwrap();
        assert_ne!(second, output);
        assert_eq!(std::fs::read_to_string(&output).unwrap(), text);
    }
    #[test]
    fn imports_plain_mailbox_url_lines_without_losing_hyphens_or_query() {
        let text = "\u{feff}name-with----hyphens@example.com----https://example.test/code?token=fixture----https://nested.test/value\r\nother@example.net----https://example.test/other\r\n";
        let rows = emails(text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].email, "name-with----hyphens@example.com");
        assert_eq!(
            rows[0].code_url,
            "https://example.test/code?token=fixture----https://nested.test/value"
        );
        assert_eq!(rows[0].imported_status, "待注册");
        assert!(rows.iter().all(|row| row.username.is_empty()));
    }
    #[test]
    fn rejects_entire_plain_list_on_invalid_row_without_echoing_secrets() {
        let good = "a@example.com----https://example.test/mail?token=fixture-private";
        for bad in [
            "broken row",
            "b@example.com----not-a-url",
            "b@invalid----https://example.test/mail",
            "b@example.com----https://user:fixture-private@example.test/mail",
            "a@EXAMPLE.com----https://example.test/other",
        ] {
            let error = emails(&format!("{good}\n{bad}"))
                .err()
                .expect("entire import must fail");
            assert!(!error.contains("fixture-private"));
            assert!(!error.contains("example.test"));
        }
    }
    #[test]
    fn imports_existing_markdown_and_rejects_partial_or_duplicate_rows() {
        let text = "# 邮箱注册清单\n\n## 1. a@example.com\nhttps://example.test/mail\n用户名：mapleandtea4728\n状态：已提交";
        assert_eq!(emails(text).unwrap()[0].imported_status, "已提交");
        assert!(emails(&format!("{text}\n{text}")).is_err());
        assert!(emails("a@example.com").is_err());
        assert!(emails(&text.replace("mapleandtea4728", "短名1234")).is_err());
        assert!(
            emails(&text.replace(
                "https://example.test/mail",
                "https://user:secret@example.test/mail"
            ))
            .is_err()
        );
    }
}
