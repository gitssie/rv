//! One provider operation for both URL-based and password-session IP rotation.
use super::{ProxyError, bounded_body};
use crate::network::{self, ProxyClient};
use rv_core::{
    StorePaths,
    workspace::{ProxyRotation, SocksProxy, WorkspaceStore},
};
use std::time::Duration;

fn control_client() -> Result<reqwest::Client, ProxyError> {
    reqwest::Client::builder()
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| ProxyError::InvalidConfiguration)
}

/// One explicit provider GET. HTTP success does not confirm the phone's new IP.
pub async fn request_change_url(url: String) -> Result<u16, String> {
    rv_core::workspace::ProxyIpConfig {
        rotation: ProxyRotation::Http,
        change_url: Some(url.clone()),
        ..Default::default()
    }
    .validate()
    .map_err(|_| "换 IP URL 必须是有效的 HTTP(S) 地址".to_owned())?;
    crate::executor::runtime()?
        .spawn(async move {
            let client = control_client().map_err(|_| "无法创建换 IP 请求".to_owned())?;
            let response = client
                .get(url)
                .send()
                .await
                .map_err(|_| "换 IP 请求未确认完成，请核实出口后再重试".to_owned())?;
            let status = response.status();
            if !status.is_success() {
                return Err(format!("换 IP 请求返回 HTTP {}", status.as_u16()));
            }
            Ok(status.as_u16())
        })
        .await
        .map_err(|_| "换 IP 请求已中断".to_owned())?
}

/// Called while the managed exit lease is held. The returned client uses the
/// resulting credentials and the complete existing front/exit chain.
pub(super) async fn switch_exit(
    paths: &StorePaths,
    proxy: &mut SocksProxy,
    expected_front: &Option<SocksProxy>,
) -> Result<ProxyClient, ProxyError> {
    match &proxy.ip.rotation {
        ProxyRotation::Http => {
            let url = proxy
                .ip
                .change_url
                .as_deref()
                .ok_or(ProxyError::MissingChangeUrl)?;
            // This is a provider control URL; observation and work still use the proxy.
            let control = control_client()?;
            match control.get(url).send().await {
                Ok(response) => {
                    if !response.status().is_success() {
                        return Err(ProxyError::RotationRejected);
                    }
                    let body = bounded_body(response, 16384)
                        .await
                        .map_err(|_| ProxyError::RotationUnconfirmed)?;
                    if serde_json::from_slice::<serde_json::Value>(&body)
                        .ok()
                        .and_then(|v| v.get("success").cloned())
                        == Some(false.into())
                    {
                        return Err(ProxyError::RotationRejected);
                    }
                }
                Err(_) => { /* Observe the exit before deciding whether it changed. */ }
            }
        }
        ProxyRotation::PasswordSession { .. } => {
            *proxy = WorkspaceStore::open(paths)
                .and_then(|mut store| store.rotate_proxy_password_session(proxy, expected_front))
                .map_err(|_| ProxyError::InvalidConfiguration)?;
        }
    }
    network::probe_snapshot_client(paths, proxy, expected_front)
        .map_err(|_| ProxyError::InvalidConfiguration)
}

#[cfg(test)]
mod manual_tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
        time::Instant,
    };

    fn provider(status: u16) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{origin}/rotate?token=sample");
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            let mut deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && requests.len() < 12 {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        let mut reader = BufReader::new(&stream);
                        let mut first = String::new();
                        reader.read_line(&mut first).unwrap();
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                                break;
                            }
                        }
                        requests.push(first);
                        drop(reader);
                        let reply = format!(
                            "HTTP/1.1 {status} Test\r\nContent-Length: 0\r\nLocation: {origin}/again\r\nConnection: close\r\n\r\n"
                        );
                        stream.write_all(reply.as_bytes()).unwrap();
                        if requests.len() == 1 {
                            deadline = Instant::now() + Duration::from_millis(150);
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                }
            }
            requests
        });
        (url, handle)
    }

    #[tokio::test]
    async fn manual_change_sends_one_get_and_keeps_query() {
        let (url, server) = provider(200);
        assert_eq!(request_change_url(url).await.unwrap(), 200);
        let requests = server.join().unwrap();
        assert_eq!(requests, vec!["GET /rotate?token=sample HTTP/1.1\r\n"]);
    }

    #[tokio::test]
    async fn manual_change_does_not_follow_redirects_or_retry_rejections() {
        for status in [302, 503] {
            let (url, server) = provider(status);
            let error = request_change_url(url).await.unwrap_err();
            assert!(error.contains(&status.to_string()));
            assert!(!error.contains("token=sample"));
            assert_eq!(server.join().unwrap().len(), 1);
        }
        assert!(
            request_change_url("https://user:do-not-echo@example.test/rotate".into())
                .await
                .unwrap_err()
                .contains("HTTP(S)")
        );
    }
}
