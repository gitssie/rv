//! Existing Markdown mailbox lists; parse and validate all rows before writing.
use rv_core::registration::Email;
use std::collections::HashSet;

pub fn emails(text: &str) -> Result<Vec<Email>, String> {
    if text.len() > 2 * 1024 * 1024 {
        return Err("邮箱清单超过 2 MiB".into());
    }
    let mut rows = Vec::new();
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
    if rows.is_empty() {
        return Err("未识别到邮箱清单，请使用现有 Markdown 邮箱格式".into());
    }
    let mut seen = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        let name = &row.username;
        let valid_name = (5..=20).contains(&name.len())
            && name.is_ascii()
            && name[..name.len() - 4]
                .bytes()
                .all(|c| c.is_ascii_lowercase())
            && name[name.len() - 4..].bytes().all(|c| c.is_ascii_digit());
        let valid_url = url::Url::parse(&row.code_url).ok().is_some_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        });
        if row.email.len() > 320
            || row.email.chars().any(char::is_whitespace)
            || !row.email.contains('.')
            || !valid_name
            || row.code_url.is_empty()
            || !valid_url
            || row.code_url.chars().any(char::is_whitespace)
        {
            return Err(format!(
                "第 {} 项资料不完整：需要邮箱、取码链接，以及小写昵称加四位数字的用户名",
                i + 1
            ));
        }
        if !seen.insert(row.email.to_lowercase()) {
            return Err(format!("第 {} 项邮箱重复", i + 1));
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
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
