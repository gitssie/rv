use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    service::service_fn,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn live_h2_read_uses_current_identity_keeps_refresh_and_manual_request_wakes_waiters() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = rv_core::AddressBook::load(paths.clone()).unwrap();
    let device = rv_core::Connection::new("phone", "127.0.0.1", 5900);
    book.upsert(device.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let id = AppId::from_idfv("C148FA97-37B0-4BA1-9DBB-AF619062F420").unwrap();
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","backup_id":"snapshot:fixture","idfv":id.as_str()}]})).unwrap();
    store
        .save_auth(
            &id,
            &AppAuth {
                access_token: "old".into(),
                refresh_token: Some("keep-rv-refresh".into()),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .set_token_source(&id, TokenSource::Phone(Some(device.id)))
        .unwrap();
    let task = store
        .enqueue_task(&id, &TaskSpec::new("products", "0 */15 * * * *"))
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let response_id = id.as_str().to_owned();
    let server = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let calls = calls.clone();
            let response_id = response_id.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let calls = calls.clone();
                    let response_id = response_id.clone();
                    async move {
                        assert_eq!(request.version(), hyper::Version::HTTP_2);
                        assert_eq!(request.uri().path(), "/api/apps/access-token");
                        assert_eq!(request.headers()["authorization"], "Bearer control-token");
                        let body = request.into_body().collect().await.unwrap().to_bytes();
                        assert_eq!(
                            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                            serde_json::json!({"bundle_id":"lt.manodrabuziai.fr"})
                        );
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        let reply = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","idfv":response_id,"access_token":if n==0 {"old"}else if n==1 {"new"}else{"rotated"},"expires_at":2000000000,"headers":{},"refresh_token":"must-not-import"});
                        Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(
                            reply.to_string(),
                        ))))
                    }
                });
                let _ =
                    hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                        .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
                        .await;
            });
        }
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "control-token".into()).unwrap();
    let bus = workspace_bus(&paths).unwrap();
    let results = bus.subscribe::<PhoneTokenResult>();
    let sync = tokio::spawn(run(paths.clone(), device.id, client));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "a valid imported token is used without reading the phone on connect"
    );
    store.request_phone_token(&id, true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), results.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    store.reject_access_token(&id, "old").unwrap();
    store.wait_for_access_token(&id).unwrap();
    for _ in 0..10 {
        store.request_phone_token(&id, false).unwrap();
    }
    store.request_phone_token(&id, true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let result = results.recv().await.unwrap();
            if result.manual {
                result.result.as_ref().unwrap();
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let auth = store.auth(&id).unwrap().unwrap();
    assert_eq!(auth.access_token, "new");
    assert_eq!(auth.refresh_token.as_deref(), Some("keep-rv-refresh"));
    assert!(store.task(&task.id).unwrap().error_code.is_none());
    // A new explicit action must read the phone even though the cached token
    // has not expired and automatic recovery is still inside its cooldown.
    let committed = store.sync_phone_token_for_action(&id).unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), committed.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 3);
    let auth = store.auth(&id).unwrap().unwrap();
    assert_eq!(auth.access_token, "rotated");
    assert_eq!(auth.refresh_token.as_deref(), Some("keep-rv-refresh"));
    assert!(!auth.access_token_rejected());
    sync.abort();
    server.abort();
}

#[tokio::test]
async fn explicit_click_reads_only_selected_active_shop() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = rv_core::AddressBook::load(paths.clone()).unwrap();
    let device = rv_core::Connection::new("phone", "127.0.0.1", 5900);
    book.upsert(device.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    for id in [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        "33333333-3333-4333-8333-333333333333",
    ] {
        store.sync_backups(device.id, "lt.manodrabuziai.fr", &serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","backup_id":format!("snapshot:{id}"),"idfv":id}]})).unwrap();
        store
            .set_token_source(
                &AppId::from_idfv(id).unwrap(),
                TokenSource::Phone(Some(device.id)),
            )
            .unwrap();
    }
    let target = store
        .phone_token_apps(device.id)
        .unwrap()
        .last()
        .unwrap()
        .id
        .clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let response_id = target.as_str().to_owned();
    let server = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let calls = calls.clone();
            let response_id = response_id.clone();
            tokio::spawn(async move {
                let service = service_fn(move |_request: Request<Incoming>| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let response_id = response_id.clone();
                    async move {
                        let reply = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","idfv":response_id,"access_token":"fresh","expires_at":2000000000,"headers":{}});
                        Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(
                            reply.to_string(),
                        ))))
                    }
                });
                let _ =
                    hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                        .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
                        .await;
            });
        }
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "control-token".into()).unwrap();
    let sync = tokio::spawn(run(paths.clone(), device.id, client));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        count.load(Ordering::SeqCst),
        0,
        "no scans for missing tokens in inactive backups"
    );
    let committed = store.sync_phone_token_for_action(&target).unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), committed.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(store.auth(&target).unwrap().unwrap().access_token, "fresh");
    let inactive = store
        .phone_token_apps(device.id)
        .unwrap()
        .first()
        .unwrap()
        .id
        .clone();
    assert_ne!(inactive, target);
    let before = store.auth(&inactive).unwrap();
    let rejected = store
        .sync_phone_token_for_action(&inactive)
        .unwrap()
        .unwrap();
    let error = tokio::time::timeout(Duration::from_secs(2), rejected.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.contains("不是手机当前 active 环境"));
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(
        store.auth(&inactive).unwrap().map(|a| a.access_token),
        before.map(|a| a.access_token)
    );
    sync.abort();
    server.abort();
}

#[tokio::test]
async fn late_old_phone_read_cannot_acknowledge_new_source_action() {
    async fn phone(
        id: String,
        token: &'static str,
    ) -> (
        u16,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let started_server = started.clone();
        let release_server = release.clone();
        let server = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let id = id.clone();
                let started = started_server.clone();
                let release = release_server.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |_request: Request<Incoming>| {
                        let id = id.clone();
                        let started = started.clone();
                        let release = release.clone();
                        async move {
                            started.notify_one();
                            release.notified().await;
                            let body = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","idfv":id,"access_token":token,"expires_at":2000000000,"headers":{}});
                            Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                Bytes::from(body.to_string()),
                            )))
                        }
                    });
                    let _ = hyper::server::conn::http2::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
                    .await;
                });
            }
        });
        (port, started, release, server)
    }
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = rv_core::AddressBook::load(paths.clone()).unwrap();
    let a = rv_core::Connection::new("A", "127.0.0.1", 5900);
    let b = rv_core::Connection::new("B", "127.0.0.1", 5901);
    book.upsert(a.clone());
    book.upsert(b.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let id = AppId::from_idfv("11111111-1111-4111-8111-111111111111").unwrap();
    store.sync_backups(a.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","backup_id":"snapshot:fixture","idfv":id.as_str()}]})).unwrap();
    store
        .set_token_source(&id, TokenSource::Phone(Some(a.id)))
        .unwrap();
    let (port_a, started_a, release_a, server_a) = phone(id.as_str().into(), "token-a").await;
    let (port_b, started_b, release_b, server_b) = phone(id.as_str().into(), "token-b").await;
    let worker_a = tokio::spawn(run(
        paths.clone(),
        a.id,
        PhoneHttpClient::new("127.0.0.1", port_a, "control-a".into()).unwrap(),
    ));
    let worker_b = tokio::spawn(run(
        paths.clone(),
        b.id,
        PhoneHttpClient::new("127.0.0.1", port_b, "control-b".into()).unwrap(),
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let first = store.sync_phone_token_for_action(&id).unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), started_a.notified())
        .await
        .unwrap();
    store
        .set_token_source(&id, TokenSource::Phone(Some(b.id)))
        .unwrap();
    let second = store.sync_phone_token_for_action(&id).unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), started_b.notified())
        .await
        .unwrap();
    release_a.notify_one();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), first.recv())
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(
        second.try_recv().is_err(),
        "old phone cannot acknowledge the new phone request"
    );
    release_b.notify_one();
    tokio::time::timeout(Duration::from_secs(2), second.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(store.auth(&id).unwrap().unwrap().access_token, "token-b");
    worker_a.abort();
    worker_b.abort();
    server_a.abort();
    server_b.abort();
}
