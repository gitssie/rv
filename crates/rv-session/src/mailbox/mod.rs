//! Provider routing and bounded verification-code retrieval. No credentials are persisted.
mod message;
mod microsoft;
mod strategies;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use std::time::Duration;
use zeroize::Zeroizing;

/// Display-only text; never execute HTML returned by a mailbox.
#[derive(Clone)]
pub struct MailMessage {
    pub id: String,
    pub subject: String,
    pub sender: String,
    pub received_at: String,
    pub body: String,
    pub code: Option<String>,
}

pub type RefreshTokenSink = std::sync::Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

pub(crate) struct Credentials {
    pub email: String,
    pub client_id: String,
    pub refresh_token: Zeroizing<String>,
    pub on_refresh: Option<RefreshTokenSink>,
}
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MailboxCredentials { contents: [redacted] }")
    }
}
impl Credentials {
    pub fn take_from(params: &mut Map<String, Value>) -> Result<Option<Self>, String> {
        let password = Zeroizing::new(
            params
                .remove("password")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
        );
        let client = params
            .remove("client_id")
            .and_then(|v| v.as_str().map(str::to_owned));
        let token = params
            .remove("refresh_token")
            .and_then(|v| v.as_str().map(str::to_owned));
        if password.is_empty() && client.is_none() && token.is_none() {
            return Ok(None);
        }
        let (Some(client_id), Some(token)) = (client, token) else {
            return Err("邮箱 OAuth 资料须包含邮箱、客户端ID和刷新令牌".into());
        };
        let refresh_token = Zeroizing::new(token);
        if client_id.trim().is_empty() || refresh_token.is_empty() {
            return Err("邮箱 OAuth 资料不完整或客户端ID格式错误".into());
        }
        let email = params["email"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        let credentials = Self {
            email,
            client_id,
            refresh_token,
            on_refresh: None,
        };
        provider_for(&credentials.email)?.validate(&credentials)?;
        params.insert("email".into(), Value::String(credentials.email.clone()));
        Ok(Some(credentials))
    }
}

/// Providers must establish mailbox identity and a pre-send baseline without modifying mail.
pub(super) trait MailboxProvider: Sync {
    fn validate(&self, credentials: &Credentials) -> Result<(), String>;
    fn prepare(
        &self,
        credentials: Credentials,
    ) -> BoxFuture<'_, Result<Box<dyn CodeMailbox>, String>>;
}
/// Read the first code for the selected recipient. Never mark mail as read.
pub(super) trait CodeMailbox: Send {
    fn latest_message(&mut self) -> BoxFuture<'_, Result<Option<MailMessage>, String>> {
        Box::pin(async { Err("此邮箱暂不支持读取邮件内容".into()) })
    }
    /// Refresh the baseline immediately before the phone sends its verification email.
    fn arm(&mut self) -> BoxFuture<'_, Result<(), String>>;
    fn poll(&mut self) -> BoxFuture<'_, Result<Option<String>, String>>;
    // Explicit user refresh reads the latest mail, including a previously fetched code.
    fn poll_latest(&mut self) -> BoxFuture<'_, Result<Option<String>, String>> {
        self.poll()
    }
    /// Independent mailbox tools do not restrict the sender to Apple.
    fn poll_latest_any(&mut self) -> BoxFuture<'_, Result<Option<String>, String>> {
        self.poll_latest()
    }
}
fn provider_for(email: &str) -> Result<&'static dyn MailboxProvider, String> {
    let (local, domain) = email.rsplit_once('@').ok_or("邮箱地址格式错误")?;
    if local.is_empty() || local.contains(['@', '\r', '\n', '\x01']) {
        return Err("邮箱地址格式错误".into());
    }
    match domain.to_ascii_lowercase().as_str() {
        "outlook.com" | "hotmail.com" | "live.com" | "msn.com" | "outlook.cn" | "hotmail.co.uk"
        | "hotmail.fr" | "hotmail.de" | "live.co.uk" => Ok(&microsoft::Microsoft),
        _ => Err("此邮箱服务暂不支持获取验证码，请填写邮箱并输入验证码".into()),
    }
}
pub fn validate_credentials(
    email: &str,
    client_id: &str,
    refresh_token: &str,
) -> Result<(), String> {
    let credentials = Credentials {
        email: email.trim().to_owned(),
        client_id: client_id.trim().to_owned(),
        refresh_token: Zeroizing::new(refresh_token.to_owned()),
        on_refresh: None,
    };
    if credentials.refresh_token.is_empty() {
        return Err("邮箱 OAuth 刷新令牌不能为空".into());
    }
    Router.validate(&credentials)
}
pub(super) struct Router;
impl MailboxProvider for Router {
    fn validate(&self, credentials: &Credentials) -> Result<(), String> {
        provider_for(&credentials.email)?.validate(credentials)
    }
    fn prepare(
        &self,
        credentials: Credentials,
    ) -> BoxFuture<'_, Result<Box<dyn CodeMailbox>, String>> {
        Box::pin(async move { provider_for(&credentials.email)?.prepare(credentials).await })
    }
}
pub(crate) struct PreparedMailbox {
    reader: Box<dyn CodeMailbox>,
}
impl PreparedMailbox {
    pub async fn prepare(
        credentials: Credentials,
        provider: &dyn MailboxProvider,
    ) -> Result<Self, String> {
        tokio::time::timeout(Duration::from_secs(30), provider.prepare(credentials))
            .await
            .map_err(|_| "邮箱授权检查超时；尚未添加邮箱".to_string())?
            .map(|reader| Self { reader })
    }
    pub async fn arm(&mut self) -> Result<(), String> {
        tokio::time::timeout(Duration::from_secs(15), self.reader.arm())
            .await
            .map_err(|_| "邮箱检查超时；尚未添加邮箱".to_string())?
    }
    async fn latest_code(&mut self) -> Result<Option<String>, String> {
        tokio::time::timeout(Duration::from_secs(30), self.reader.poll_latest())
            .await
            .map_err(|_| "读取验证码超时，请稍后重新获取".to_string())?
    }
    pub async fn read_latest(&mut self) -> Result<String, String> {
        self.latest_code()
            .await?
            .ok_or_else(|| "最新一封邮件没有可用验证码，请稍后重新获取".into())
    }
    pub async fn wait_code(&mut self) -> Result<String, String> {
        tokio::time::timeout(Duration::from_secs(150), async {
            // Apple has issued the challenge; allow initial email delivery to settle.
            tokio::time::sleep(Duration::from_secs(3)).await;
            loop {
                if let Some(code) = self.reader.poll().await? {
                    return Ok(code);
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        })
        .await
        .map_err(|_| "未收到新的邮箱验证码，请输入验证码或重新获取；请勿重复添加邮箱".to_string())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn first_poll_waits_for_mail_delivery() {
        struct Reader(tokio::time::Instant);
        impl CodeMailbox for Reader {
            fn arm(&mut self) -> BoxFuture<'_, Result<(), String>> {
                Box::pin(async { Ok(()) })
            }
            fn poll(&mut self) -> BoxFuture<'_, Result<Option<String>, String>> {
                Box::pin(async move {
                    assert!(self.0.elapsed() >= Duration::from_secs(3));
                    Ok(Some("012345".into()))
                })
            }
        }
        let mut mailbox = PreparedMailbox {
            reader: Box::new(Reader(tokio::time::Instant::now())),
        };
        assert_eq!(mailbox.wait_code().await.unwrap(), "012345");
    }
    #[test]
    fn routes_exact_domains_and_rejects_partial_credentials() {
        assert!(provider_for("a@HOTMAIL.COM").is_ok());
        assert!(provider_for("a@outlook.com.evil.test").is_err());
        assert!(provider_for("a@gmail.com").is_err());
        let mut p = serde_json::json!({"email":"a@outlook.com","password":"demo"})
            .as_object()
            .unwrap()
            .clone();
        assert!(Credentials::take_from(&mut p).is_err());
    }
}

/// Failure stages for the independent desktop mailbox tool.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    InvalidCredentials,
    Authorization,
    Read,
    NoCode,
    CredentialStorage,
    Unavailable,
}

impl ReadError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::InvalidCredentials => "邮箱资料不完整或格式有误，请检查后重试",
            Self::Authorization => "邮箱登录失败，请检查邮箱资料或稍后重试",
            Self::Read => "邮件读取失败，请稍后重试",
            Self::NoCode => "最新邮件中没有可用验证码，请稍后重试",
            Self::CredentialStorage => "邮箱授权更新未能保存，请刷新邮箱列表后重试",
            Self::Unavailable => "暂时无法获取邮件，请稍后重试",
        }
    }
}

/// Run on a background thread; this tool never sends commands to a phone.
pub fn read_latest_blocking(
    email: &str,
    client_id: &str,
    refresh_token: &str,
) -> Result<String, ReadError> {
    validate_credentials(email, client_id, refresh_token)
        .map_err(|_| ReadError::InvalidCredentials)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ReadError::Unavailable)?;
    runtime.block_on(read_with_provider(
        Credentials {
            email: email.trim().to_owned(),
            client_id: client_id.trim().to_owned(),
            refresh_token: Zeroizing::new(refresh_token.to_owned()),
            on_refresh: None,
        },
        &Router,
    ))
}

/// Read on a background thread; mailbox credentials are resolved by the caller.
pub fn read_latest_message_blocking(
    email: &str,
    client_id: &str,
    refresh_token: &str,
    on_refresh: Option<RefreshTokenSink>,
) -> Result<Option<MailMessage>, ReadError> {
    validate_credentials(email, client_id, refresh_token)
        .map_err(|_| ReadError::InvalidCredentials)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ReadError::Unavailable)?;
    runtime.block_on(async {
        let mut mailbox = PreparedMailbox::prepare(
            Credentials {
                email: email.trim().to_owned(),
                client_id: client_id.trim().to_owned(),
                refresh_token: Zeroizing::new(refresh_token.to_owned()),
                on_refresh,
            },
            &Router,
        )
        .await
        .map_err(|error| {
            if error == "邮箱授权更新保存失败，请重试" {
                ReadError::CredentialStorage
            } else {
                ReadError::Authorization
            }
        })?;
        tokio::time::timeout(Duration::from_secs(30), mailbox.reader.latest_message())
            .await
            .map_err(|_| ReadError::Read)?
            .map_err(|_| ReadError::Read)
    })
}

async fn read_with_provider(
    credentials: Credentials,
    provider: &dyn MailboxProvider,
) -> Result<String, ReadError> {
    let mut mailbox = PreparedMailbox::prepare(credentials, provider)
        .await
        .map_err(|_| ReadError::Authorization)?;
    tokio::time::timeout(Duration::from_secs(30), mailbox.reader.poll_latest_any())
        .await
        .map_err(|_| ReadError::Read)?
        .map_err(|_| ReadError::Read)?
        .ok_or(ReadError::NoCode)
}

#[cfg(test)]
mod read_tests {
    use super::*;
    struct Provider(u8);
    impl MailboxProvider for Provider {
        fn validate(&self, _: &Credentials) -> Result<(), String> {
            Ok(())
        }
        fn prepare(&self, _: Credentials) -> BoxFuture<'_, Result<Box<dyn CodeMailbox>, String>> {
            Box::pin(async move {
                if self.0 == 0 {
                    return Err("授权检查超时".into());
                }
                Ok(Box::new(Reader(self.0)) as Box<dyn CodeMailbox>)
            })
        }
    }
    struct Reader(u8);
    impl CodeMailbox for Reader {
        fn arm(&mut self) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn poll(&mut self) -> BoxFuture<'_, Result<Option<String>, String>> {
            Box::pin(async move {
                match self.0 {
                    1 => Err("读取超时".into()),
                    2 => Ok(None),
                    _ => Ok(Some("012345".into())),
                }
            })
        }
    }
    #[tokio::test]
    async fn separates_authorization_read_failure_and_missing_code() {
        for (stage, expected) in [
            (0, Err(ReadError::Authorization)),
            (1, Err(ReadError::Read)),
            (2, Err(ReadError::NoCode)),
            (3, Ok("012345".into())),
        ] {
            let credentials = Credentials {
                email: "mail@outlook.com".into(),
                client_id: "client".into(),
                refresh_token: Zeroizing::new("token".into()),
                on_refresh: None,
            };
            assert_eq!(
                read_with_provider(credentials, &Provider(stage)).await,
                expected
            );
        }
    }
}
