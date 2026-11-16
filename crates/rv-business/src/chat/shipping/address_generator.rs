//! Direct France-only address generator. Format validation is not proof of deliverability.
//! No shop authentication, retries, persistence or Vinted mutations belong in this client.
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::{fmt, time::Duration};

const ENDPOINT: &str = "https://www.meiguodizhi.com/api/v1/dz";
const REQUEST_BODY: &str = r#"{"city":"","path":"/fr-address","method":"refresh"}"#;
const MAX_BODY: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Only shipping fields are retained. No Debug/Display: this contains personal data.
/// Format checks do not establish that the generated address is deliverable.
pub struct FranceAddress {
    pub full_name: String,
    pub country_code: &'static str,
    pub region: Option<String>,
    pub city: String,
    pub line1: String,
    pub postal_code: String,
    pub telephone: Option<String>,
}

#[derive(Deserialize)]
struct ProviderResponse {
    status: String,
    address: Option<ProviderAddress>,
}
#[derive(Deserialize)]
struct ProviderAddress {
    #[serde(rename = "Full_Name")]
    full_name: String,
    #[serde(rename = "State")]
    region: Option<String>,
    #[serde(rename = "City")]
    city: String,
    #[serde(rename = "Address")]
    line1: String,
    #[serde(rename = "Zip_Code")]
    postal_code: String,
    #[serde(rename = "Telephone")]
    telephone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddressGeneratorError {
    Runtime,
    Client,
    Timeout,
    Network,
    Http(u16),
    BodyTooLarge,
    InvalidDocument,
    ProviderRejected,
    InvalidAddress,
}
impl fmt::Display for AddressGeneratorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime => f.write_str("地址生成任务未能完成"),
            Self::Client => f.write_str("无法初始化地址生成服务"),
            Self::Timeout => f.write_str("法国地址生成请求超时"),
            Self::Network => f.write_str("无法连接法国地址生成服务"),
            Self::Http(403) => f.write_str("法国地址服务拒绝访问（HTTP 403），未自动重试"),
            Self::Http(code) => write!(f, "法国地址服务返回 HTTP {code}"),
            Self::BodyTooLarge => f.write_str("法国地址服务返回的数据过大"),
            Self::InvalidDocument => f.write_str("法国地址服务返回的数据格式无效"),
            Self::ProviderRejected => f.write_str("法国地址服务未能生成地址"),
            Self::InvalidAddress => f.write_str("法国地址服务返回的地址字段不完整或邮编格式无效"),
        }
    }
}
impl std::error::Error for AddressGeneratorError {}

fn client() -> Result<Client, AddressGeneratorError> {
    Client::builder()
        // This independent provider receives only the fixed request below, never
        // a Vinted client, Authorization, cookies or device/session headers.
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|_| AddressGeneratorError::Client)
}
fn transport_error(error: reqwest::Error) -> AddressGeneratorError {
    // Never expose raw request errors or provider bodies to logs/UI.
    if error.is_timeout() {
        AddressGeneratorError::Timeout
    } else {
        AddressGeneratorError::Network
    }
}

/// Submit the supplied France request once on RV's existing async executor.
/// The fixed provider endpoint is independent from the shop API and its token.
/// Parses the verified provider response, retaining only shipping address fields.
/// This does not submit an address to Vinted or generate a shipping label.
pub async fn generate_france() -> Result<FranceAddress, AddressGeneratorError> {
    crate::executor::runtime()
        .map_err(|_| AddressGeneratorError::Runtime)?
        .spawn(async {
            let client = client()?;
            request(&client, ENDPOINT).await
        })
        .await
        .map_err(|_| AddressGeneratorError::Runtime)?
}
async fn request(client: &Client, endpoint: &str) -> Result<FranceAddress, AddressGeneratorError> {
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut response = client
            .post(endpoint)
            // Match the supplied working curl -d request: raw JSON body with
            // curl's default form content type (not form-encoded key/value data).
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(REQUEST_BODY)
            .send()
            .await
            .map_err(transport_error)?;
        if !response.status().is_success() {
            // Do not retry 403/429, follow challenges or parse arbitrary error
            // bodies as addresses. Dropping the response also bounds error I/O.
            return Err(AddressGeneratorError::Http(response.status().as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|size| size > MAX_BODY as u64)
        {
            return Err(AddressGeneratorError::BodyTooLarge);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if body.len().saturating_add(chunk.len()) > MAX_BODY {
                return Err(AddressGeneratorError::BodyTooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        parse_document(response.status(), &body)
    })
    .await
    .map_err(|_| AddressGeneratorError::Timeout)?
}
fn parse_document(status: StatusCode, body: &[u8]) -> Result<FranceAddress, AddressGeneratorError> {
    if !status.is_success() {
        return Err(AddressGeneratorError::Http(status.as_u16()));
    }
    if body.len() > MAX_BODY {
        return Err(AddressGeneratorError::BodyTooLarge);
    }
    let response: ProviderResponse =
        serde_json::from_slice(body).map_err(|_| AddressGeneratorError::InvalidDocument)?;
    if response.status != "ok" {
        return Err(AddressGeneratorError::ProviderRejected);
    }
    let address = response
        .address
        .ok_or(AddressGeneratorError::InvalidAddress)?;
    let full_name = address.full_name.trim().to_owned();
    let city = address.city.trim().to_owned();
    let line1 = address.line1.trim().to_owned();
    let postal_code = address.postal_code.trim().to_owned();
    if full_name.is_empty()
        || city.is_empty()
        || line1.is_empty()
        || postal_code.len() != 5
        || !postal_code.bytes().all(|v| v.is_ascii_digit())
    {
        return Err(AddressGeneratorError::InvalidAddress);
    }
    let nonempty =
        |value: Option<String>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    Ok(FranceAddress {
        full_name,
        country_code: "FR",
        region: nonempty(address.region),
        city,
        line1,
        postal_code,
        telephone: nonempty(address.telephone),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture() -> Value {
        json!({"status":"ok","address":{"Full_Name":" Test Person ","Address":" 11 Test Avenue ","City":" Paris ","Zip_Code":"75001","State":"Île-de-France","Telephone":"+33 600000000","Credit_Card_Number":"ignored","Password":"ignored"}})
    }
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn server(
        status: u16,
        content_type: &str,
        body: &str,
    ) -> (String, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/api/v1/dz", listener.local_addr().unwrap());
        let response = format!(
            "HTTP/1.1 {status} Result\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nLocation: /must-not-follow\r\n\r\n{body}",
            body.len()
        );
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut chunk = [0; 2048];
            loop {
                let n = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk))
                    .await
                    .unwrap()
                    .unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                    let size = headers
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap();
                    if bytes.len() >= end + 4 + size {
                        break;
                    }
                }
            }
            stream.write_all(response.as_bytes()).await.unwrap();
            drop(stream);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), listener.accept())
                    .await
                    .is_err(),
                "request must not retry or follow redirects"
            );
            bytes
        });
        (endpoint, task)
    }
    #[tokio::test]
    async fn fixed_request_maps_only_shipping_fields_without_shop_credentials() {
        let expected = fixture();
        let (endpoint, server) = server(200, "application/json", &expected.to_string()).await;
        let reply = request(&client().unwrap(), &endpoint).await.unwrap();
        assert_eq!(reply.full_name, "Test Person");
        assert_eq!(reply.line1, "11 Test Avenue");
        assert_eq!(reply.city, "Paris");
        assert_eq!(reply.postal_code, "75001");
        assert_eq!(reply.country_code, "FR");
        assert_eq!(reply.region.as_deref(), Some("Île-de-France"));
        assert_eq!(reply.telephone.as_deref(), Some("+33 600000000"));
        let raw = server.await.unwrap();
        let end = raw.windows(4).position(|v| v == b"\r\n\r\n").unwrap();
        let headers = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
        assert!(headers.starts_with("post /api/v1/dz http/1.1"));
        assert!(headers.contains("content-type: application/x-www-form-urlencoded"));
        assert!(
            !headers.contains("authorization:")
                && !headers.contains("cookie:")
                && !headers.contains("x-session-id:")
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&raw[end + 4..]).unwrap(),
            json!({"city":"","path":"/fr-address","method":"refresh"})
        );
    }
    #[tokio::test]
    async fn rejected_and_redirected_requests_are_never_replayed() {
        for status in [403, 429, 302] {
            let (endpoint, server) = server(
                status,
                "application/json",
                "{\"error\":\"private provider detail\"}",
            )
            .await;
            let error = request(&client().unwrap(), &endpoint).await.err().unwrap();
            assert_eq!(error, AddressGeneratorError::Http(status));
            assert!(!error.to_string().contains("private"));
            server.await.unwrap();
        }
    }
    #[test]
    fn malformed_or_oversized_documents_do_not_become_addresses() {
        for bytes in [
            b"<html>challenge</html>".as_slice(),
            b"null",
            b"[]",
            b"\"text\"",
        ] {
            assert!(matches!(
                parse_document(StatusCode::OK, bytes),
                Err(AddressGeneratorError::InvalidDocument)
            ));
        }
        assert!(matches!(
            parse_document(StatusCode::OK, &vec![b' '; MAX_BODY + 1]),
            Err(AddressGeneratorError::BodyTooLarge)
        ));
        assert!(matches!(
            parse_document(StatusCode::FORBIDDEN, b"{}"),
            Err(AddressGeneratorError::Http(403))
        ));
    }
    #[test]
    fn unsuccessful_or_incomplete_addresses_are_rejected() {
        assert!(matches!(
            parse_document(StatusCode::OK, br#"{"status":"error"}"#),
            Err(AddressGeneratorError::ProviderRejected)
        ));
        assert!(matches!(
            parse_document(StatusCode::OK, br#"{"status":"ok"}"#),
            Err(AddressGeneratorError::InvalidAddress)
        ));
        for (key, value) in [
            ("Full_Name", " "),
            ("Address", ""),
            ("City", ""),
            ("Zip_Code", "7500"),
            ("Zip_Code", "abcde"),
        ] {
            let mut v = fixture();
            v["address"][key] = json!(value);
            assert!(matches!(
                parse_document(StatusCode::OK, v.to_string().as_bytes()),
                Err(AddressGeneratorError::InvalidAddress)
            ));
        }
    }
}
