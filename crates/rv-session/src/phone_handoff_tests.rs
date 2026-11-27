use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    service::service_fn,
};
use std::sync::{Arc, Mutex};

const ID: &str = "C9EB7804-2062-4519-AC8D-6F68972574F3";
const BUNDLE: &str = "lt.manodrabuziai.fr";
fn manifest(data_hash: &str, archive: &[u8]) -> Vec<u8> {
    let mut info = plist::Dictionary::new();
    info.insert("sha256".into(), plist::Value::String(data_hash.into()));
    let mut state = plist::Dictionary::new();
    state.insert("sha256".into(), plist::Value::String(state_sha256(archive)));
    state.insert(
        "archiveSize".into(),
        plist::Value::Integer((archive.len() as u64).into()),
    );
    let mut root = plist::Dictionary::new();
    for (key, value) in [
        ("format", "ShadowAppState2"),
        ("bundleID", BUNDLE),
        ("idfv", ID),
    ] {
        root.insert(key.into(), plist::Value::String(value.into()));
    }
    root.insert("archiveInfo".into(), plist::Value::Dictionary(info));
    root.insert("stateArchiveInfo".into(), plist::Value::Dictionary(state));
    let mut bytes = Vec::new();
    plist::Value::Dictionary(root)
        .to_writer_binary(&mut bytes)
        .unwrap();
    bytes
}
#[derive(Default)]
struct Phone {
    manifest: Vec<u8>,
    state: Vec<u8>,
    writes: Vec<String>,
    calls: Vec<String>,
    stopped: bool,
}
async fn run_case(corrupt_readback: bool, different_data: bool, stop_mode: u8) {
    let archive = vec![42; 450_000];
    let expected = manifest(&"a".repeat(64), &archive);
    let phone = Arc::new(Mutex::new(Phone {
        manifest: manifest(&if different_data { "b" } else { "a" }.repeat(64), b"old"),
        state: b"old".to_vec(),
        writes: Vec::new(),
        calls: Vec::new(),
        stopped: false,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = phone.clone();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = service_fn(move |request: Request<Incoming>| {
            let phone = state.clone();
            async move {
                assert_eq!(request.version(), hyper::Version::HTTP_2);
                assert_eq!(request.headers()["authorization"], "Bearer fixture");
                let path = request.uri().path().to_owned();
                let body = request.into_body().collect().await.unwrap().to_bytes();
                let input: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let mut phone = phone.lock().unwrap();
                phone.calls.push(path.clone());
                let output = if path == "/api/app-state/stop" {
                    assert_eq!(input["bundle_id"], BUNDLE);
                    json!({"operation_id":"stop-op","method":"stop","status":"running"})
                        .to_string()
                        .into_bytes()
                } else if path == "/api/app-state/result" {
                    assert_eq!(input["operation_id"], "stop-op");
                    phone.stopped = stop_mode == 0;
                    let mut result = json!({"operation_id":"stop-op","method":"stop","status":"completed",
                        "result":{"bundle_id":BUNDLE,"running":stop_mode==2,"main_running":stop_mode==2,"extension_process_count":0}});
                    if stop_mode == 1 {
                        result["error"] = json!({"message":"fixture stop failed"});
                    }
                    result.to_string().into_bytes()
                } else if path == "/api/app-state/release" {
                    assert_eq!(input["backup_id"], format!("snapshot:{ID}"));
                    json!({"operation_id":"release-op","method":"release","status":"completed","result":{"owner":"phone"}}).to_string().into_bytes()
                } else if path == "/api/app-state/upload" {
                    assert_eq!(input["requester"], "rv");
                    assert!(phone.stopped, "write must follow confirmed process exit");
                    let part = input["part"].as_str().unwrap().to_string();
                    let before =
                        plist::Value::from_reader(std::io::Cursor::new(&phone.manifest)).unwrap();
                    assert_eq!(
                        input["data_sha256"].as_str(),
                        before.as_dictionary().unwrap()["archiveInfo"]
                            .as_dictionary()
                            .unwrap()["sha256"]
                            .as_string()
                    );
                    phone.writes.push(part.clone());
                    let offset = input["offset"].as_u64().unwrap() as usize;
                    let bytes = STANDARD.decode(input["data"].as_str().unwrap()).unwrap();
                    let target = if part == "state" {
                        &mut phone.state
                    } else {
                        &mut phone.manifest
                    };
                    if offset == 0 {
                        target.clear();
                    }
                    assert_eq!(target.len(), offset);
                    target.extend_from_slice(&bytes);
                    json!({"ok":true,"received":target.len(),"complete":target.len() as u64==input["total"].as_u64().unwrap()}).to_string().into_bytes()
                } else {
                    assert!(phone.stopped, "download must follow confirmed process exit");
                    assert_eq!(path, "/api/app-state/download");
                    assert!(input.get("requester").is_none());
                    if input["part"] == "manifest" {
                        phone.manifest.clone()
                    } else if corrupt_readback {
                        b"corrupted".to_vec()
                    } else {
                        phone.state.clone()
                    }
                };
                Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(output))))
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
    let result = write_parts(
        &client,
        &AppId::from_idfv(ID).unwrap(),
        BUNDLE,
        "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        &expected,
        &archive,
    )
    .await;
    let phone = phone.lock().unwrap();
    assert_eq!(result.is_ok(), stop_mode == 0 && !corrupt_readback);
    assert_eq!(
        &phone.calls[..2],
        ["/api/app-state/stop", "/api/app-state/result"]
    );
    if stop_mode != 0 {
        assert_eq!(phone.calls.len(), 2);
        assert!(phone.writes.is_empty());
        assert_eq!(phone.state, b"old");
        server.abort();
        return;
    }
    assert_eq!(phone.writes, vec!["state", "state", "state", "manifest"]);
    let actual = plist::Value::from_reader(std::io::Cursor::new(&phone.manifest)).unwrap();
    let local = plist::Value::from_reader(std::io::Cursor::new(&expected)).unwrap();
    let actual = actual.as_dictionary().unwrap();
    assert_eq!(
        actual["archiveInfo"].as_dictionary().unwrap()["sha256"].as_string(),
        Some(if different_data { "b" } else { "a" }.repeat(64).as_str())
    );
    assert_eq!(
        actual.get("stateArchiveInfo"),
        local.as_dictionary().unwrap().get("stateArchiveInfo")
    );
    assert_eq!(phone.state.len(), archive.len());
    assert_eq!(
        phone.calls.last().unwrap(),
        if corrupt_readback {
            "/api/app-state/download"
        } else {
            "/api/app-state/release"
        }
    );
    assert_eq!(
        phone
            .calls
            .iter()
            .filter(|p| p.as_str() == "/api/app-state/release")
            .count(),
        if corrupt_readback { 0 } else { 1 }
    );
    server.abort();
}
#[tokio::test]
async fn phone_handoff_writes_state_then_manifest_and_reads_both_back() {
    run_case(false, false, 0).await;
}
#[tokio::test]
async fn phone_handoff_rejects_corrupt_readback() {
    run_case(true, false, 0).await;
}
#[tokio::test]
async fn phone_handoff_preserves_current_phone_data_when_local_archive_info_is_old() {
    run_case(false, true, 0).await;
}

#[tokio::test]
async fn phone_handoff_never_reads_or_writes_state_when_stop_fails() {
    run_case(false, false, 1).await;
}
#[tokio::test]
async fn phone_handoff_does_not_treat_stop_ack_or_running_process_as_exit() {
    run_case(false, false, 2).await;
}

async fn live_identity_peer(
    body: serde_json::Value,
) -> (
    PhoneHttpClient,
    Arc<Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = service_fn(move |request: Request<Incoming>| {
            let body = body.clone();
            let observed = observed.clone();
            async move {
                assert_eq!(request.version(), hyper::Version::HTTP_2);
                assert_eq!(request.headers()["authorization"], "Bearer fixture");
                let path = request.uri().path().to_string();
                observed.lock().unwrap().push(path.clone());
                assert_eq!(
                    path, "/api/app-state/list",
                    "active detection must use independent catalog identity, never token or save interfaces"
                );
                let input: serde_json::Value = serde_json::from_slice(
                    &request.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert_eq!(input, json!({"bundle_id":BUNDLE}));
                Ok::<_,std::convert::Infallible>(Response::new(Full::new(Bytes::from(json!({"operation_id":"list-op","method":"list","status":"completed","result":body}).to_string()))))
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    (
        PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap(),
        calls,
        server,
    )
}
#[tokio::test]
async fn readonly_probe_rejects_active_before_state_download_or_credential_changes() {
    use rv_core::{AddressBook, Connection};
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = AddressBook::load(paths.clone()).unwrap();
    let device = Connection::new("fixture", "192.0.2.1", 5900);
    book.upsert(device.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    // Matches the actual Shadow catalog shape: no current_backup_id field.
    store
        .sync_backups(
            device.id,
            BUNDLE,
            &json!({"bundle_id":BUNDLE,"format":"ShadowAppState2",
        "backups":[{"backup_id":format!("snapshot:{ID}"),"kind":"snapshot","idfv":ID}]}),
        )
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let before = store.execution(&id).unwrap();
    let (client, calls, server) = live_identity_peer(
        json!({"bundle_id":BUNDLE,"format":"ShadowAppState2","current_idfv":ID,"backups":[]}),
    )
    .await;
    let command = AppCommand::TakeoverBackup {
        backup_and_reset_active: false,
        app_id: id.clone(),
        bundle: BUNDLE.into(),
        backup: format!("snapshot:{ID}"),
        store_root: paths.root.clone(),
        device_id: device.id,
        operation_id: before.operation_id.clone(),
    };
    let error = execute(&client, &command).await.unwrap_err();
    assert!(
        error.contains("active") && error.contains("未开始接管"),
        "{error}"
    );
    assert_eq!(calls.lock().unwrap().as_slice(), ["/api/app-state/list"]);
    assert!(store.auth(&id).unwrap().is_none());
    assert!(store.app_state_info(&id).unwrap().is_none());
    assert_eq!(
        store.execution(&id).unwrap().operation_id,
        before.operation_id
    );
    server.abort();
}
#[tokio::test]
async fn inactive_identity_is_accepted_but_missing_identity_is_not_guessed() {
    for (current, allowed) in [
        (Some("7A70B21A-2F9D-4F66-81C4-6D21355758D7"), true),
        (Some("null"), true),
        (Some("invalid"), false),
        (None, false),
    ] {
        let mut value = json!({"bundle_id":BUNDLE,"format":"ShadowAppState2","backups":[]});
        if let Some(current) = current {
            value["current_idfv"] = if current == "null" {
                serde_json::Value::Null
            } else {
                json!(current)
            };
        }
        let (client, _, server) = live_identity_peer(value).await;
        assert_eq!(
            require_inactive_backup(&client, &AppId::from_idfv(ID).unwrap(), BUNDLE)
                .await
                .is_ok(),
            allowed
        );
        server.abort();
    }
}

#[test]
fn phone_handoff_error_details_preserve_unknown_and_legacy_errors() {
    let message = phone_service_failure(
        "回写",
        409,
        &json!({"error":"legacy upload failed","error_code":"snapshot_conflict"}),
    );
    assert!(message.contains("HTTP 409") && message.contains("legacy upload failed"));
    let message = phone_service_failure(
        "回写",
        500,
        &json!({"error":"Import interrupted","error_code":"outcome_unknown","outcome_unknown":true}),
    );
    assert!(message.contains("结果未知") && message.contains("勿自动重试"));
    assert!(!message.contains("可重试交接"));
    let known = phone_service_failure(
        "回写",
        422,
        &json!({"error":{"message":"Invalid snapshot","error_code":"invalid_archive","state_may_be_partial":true}}),
    );
    assert!(known.contains("Invalid snapshot") && !known.contains("结果未知"));
    let unsafe_message = phone_service_failure(
        "读取",
        503,
        &json!({"error":{"message":"injected\nlog","error_code":"helper_unavailable"}}),
    );
    assert!(unsafe_message.contains("helper_unavailable") && !unsafe_message.contains('\n'));
}

#[tokio::test]
async fn takeover_claim_precedes_rv_download_and_download_failure_keeps_claim() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = service_fn(move |request: Request<Incoming>| {
            let observed = observed.clone();
            async move {
                let path = request.uri().path().to_owned();
                observed.lock().unwrap().push(path.clone());
                let input: serde_json::Value = serde_json::from_slice(
                    &request.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                let (status, body) = match path.as_str() {
                    "/api/app-state/list" => (
                        200,
                        json!({"operation_id":"list-op","method":"list","status":"completed","result":{"bundle_id":BUNDLE,"current_idfv":null,"backups":[]}}),
                    ),
                    "/api/app-state/claim" => {
                        assert_eq!(
                            input,
                            json!({"bundle_id":BUNDLE,"backup_id":format!("snapshot:{ID}")})
                        );
                        (
                            200,
                            json!({"operation_id":"claim-op","method":"claim","status":"completed","result":{"owner":"rv"}}),
                        )
                    }
                    "/api/app-state/download" => {
                        assert!(input.get("requester").is_none());
                        (503, json!({"error":"fixture unavailable"}))
                    }
                    _ => panic!("unexpected mutation {path}"),
                };
                Ok::<_, std::convert::Infallible>(
                    Response::builder()
                        .status(status)
                        .body(Full::new(Bytes::from(body.to_string())))
                        .unwrap(),
                )
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
    assert!(
        takeover_state(
            &client,
            &AppId::from_idfv(ID).unwrap(),
            BUNDLE,
            &format!("snapshot:{ID}")
        )
        .await
        .is_err()
    );
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        [
            "/api/app-state/list",
            "/api/app-state/claim",
            "/api/app-state/download"
        ]
    );
    server.abort();
}

#[tokio::test]
async fn released_handoff_recovery_only_reads_and_compares_without_upload_or_claim() {
    for matches in [true, false] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let service = service_fn(move |request: Request<Incoming>| async move {
                assert_eq!(request.uri().path(), "/api/app-state/download");
                let input: serde_json::Value = serde_json::from_slice(
                    &request.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                assert!(input.get("requester").is_none());
                assert_eq!(input["state_sha256"], state_sha256(b"latest"));
                Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from_static(
                    if matches { b"latest" } else { b"older" },
                ))))
            });
            let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
                .await;
        });
        let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
        assert_eq!(
            confirm_released_state(&client, BUNDLE, &format!("snapshot:{ID}"), b"latest")
                .await
                .is_ok(),
            matches
        );
        server.abort();
    }
}

#[tokio::test]
async fn already_phone_retry_preserves_running_phone_without_stop_or_upload() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let running = Arc::new(Mutex::new(true));
    let phone_running = running.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = service_fn(move |request: Request<Incoming>| {
            let observed = observed.clone();
            let phone_running = phone_running.clone();
            async move {
                let path = request.uri().path().to_owned();
                observed.lock().unwrap().push(path.clone());
                let body = if path == "/api/app-state/ownership" {
                    json!({"operation_id":"owner-op","method":"ownership","status":"completed","result":{"owner":"phone"}}).to_string().into_bytes()
                } else if path == "/api/app-state/download" {
                    assert!(*phone_running.lock().unwrap());
                    let input: serde_json::Value = serde_json::from_slice(
                        &request.into_body().collect().await.unwrap().to_bytes(),
                    )
                    .unwrap();
                    assert!(input.get("requester").is_none());
                    b"latest".to_vec()
                } else {
                    panic!("read-only retry must not mutate phone: {path}")
                };
                Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(body))))
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
    publish_or_confirm_handoff(
        &client,
        &AppId::from_idfv(ID).unwrap(),
        BUNDLE,
        &format!("snapshot:{ID}"),
        "operation",
        b"unused",
        b"latest",
    )
    .await
    .unwrap();
    assert!(*running.lock().unwrap());
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        ["/api/app-state/ownership", "/api/app-state/download"]
    );
    server.abort();
}

// Build real state storage so the production execute path (including the durable
// task fence, upload, release, native restore and local commit) is exercised.
fn activation_fixture() -> (tempfile::TempDir, StorePaths, AppId, rv_core::ConnectionId) {
    use rv_core::{AddressBook, Connection};
    fn encode(value: &plist::Value) -> Vec<u8> {
        let mut data = Vec::new();
        value.to_writer_binary(&mut data).unwrap();
        data
    }
    let records = plist::Value::Array(
        [("token", "latest"), ("refresh_token", "latest-refresh")]
            .into_iter()
            .map(|(account, value)| {
                plist::Value::Dictionary(
                    [
                        ("svce".to_owned(), plist::Value::String("Vintedfr".into())),
                        ("acct".to_owned(), plist::Value::String(account.into())),
                        (
                            "v_Data".to_owned(),
                            plist::Value::Data(value.as_bytes().to_vec()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                )
            })
            .collect(),
    );
    let payloads = [
        ("keychain/records.plist", encode(&records)),
        (
            "identity/state.plist",
            plist_bytes(&json!({"data":{"VendorIdentifier":ID}})),
        ),
        (
            "preferences/records.plist",
            plist_bytes(&json!({"version":1,"records":[]})),
        ),
    ];
    let mut tar = tar::Builder::new(zstd::stream::Encoder::new(Vec::new(), 3).unwrap());
    for (name, data) in &payloads {
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(0o600);
        header.set_cksum();
        tar.append_data(&mut header, name, data.as_slice()).unwrap();
    }
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let entries: Vec<_> = payloads
        .iter()
        .map(|(name, data)| json!({"path":name,"size":data.len(),"sha256":state_sha256(data)}))
        .collect();
    let manifest = plist_bytes(
        &json!({"format":"ShadowAppState2","bundleID":BUNDLE,"idfv":ID,"version":"1.0","build":"1","owner":"rv",
        "archiveInfo":{"sha256":"a".repeat(64)},
        "stateArchiveInfo":{"format":"pax","compression":"zstd","archiveSize":archive.len(),"sha256":state_sha256(&archive),"entries":entries}}),
    );
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = AddressBook::load(paths.clone()).unwrap();
    let phone = Connection::new("fixture", "127.0.0.1", 9);
    book.upsert(phone.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    store.sync_backups(phone.id, BUNDLE, &json!({"bundle_id":BUNDLE,"backups":[{"kind":"snapshot","backup_id":format!("snapshot:{ID}"),"idfv":ID}]})).unwrap();
    let state = ShadowAppState::decode(
        &id,
        BUNDLE,
        manifest,
        archive,
        AppDeviceInfo {
            model: "iPhone9,2".into(),
            os_version: "15.8.8".into(),
        },
    )
    .unwrap();
    store.import_app_state(&id, Some(phone.id), &state).unwrap();
    (dir, paths, id, phone.id)
}
fn plist_bytes(value: &serde_json::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, value).unwrap();
    bytes
}

#[derive(Default)]
struct ActivationPhone {
    calls: Vec<String>,
    manifest: Vec<u8>,
    archive: Vec<u8>,
    restored: bool,
    released: bool,
    post_restore_reads: usize,
    restored_at: Option<std::time::Instant>,
    last_recheck: Option<std::time::Instant>,
}
async fn activation_case(activate: bool, mode: &str) {
    let (_dir, paths, id, device) = activation_fixture();
    let operation = WorkspaceStore::open(&paths)
        .unwrap()
        .begin_phone_handoff(&id, device)
        .unwrap()
        .operation_id;
    let phone = Arc::new(Mutex::new(ActivationPhone {
        manifest: manifest(&"a".repeat(64), b"old"),
        ..Default::default()
    }));
    let shared = phone.clone();
    let mode = mode.to_owned();
    let server_mode = mode.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let service = service_fn(move |request: Request<Incoming>| {
            let shared = shared.clone();
            let mode = server_mode.clone();
            async move {
                assert_eq!(request.version(), hyper::Version::HTTP_2);
                assert_eq!(request.headers()["authorization"], "Bearer fixture");
                let path = request.uri().path().to_owned();
                let input: serde_json::Value = serde_json::from_slice(
                    &request.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                let mut phone = shared.lock().unwrap();
                phone.calls.push(path.clone());
                let output = match path.as_str() {
                    "/api/app-state/list" => {
                        let stale = phone.restored && ((mode=="delayed-restore" && phone.post_restore_reads<2)
                            || (mode=="slow-preference" && phone.restored_at.unwrap().elapsed()<std::time::Duration::from_secs(5)));
                        if phone.restored {
                            assert!(phone.restored_at.unwrap().elapsed()>=std::time::Duration::from_secs(3));
                            if let Some(last)=phone.last_recheck {assert!(last.elapsed()>=std::time::Duration::from_secs(3));}
                            phone.last_recheck=Some(std::time::Instant::now());
                            phone.post_restore_reads+=1;
                        }
                        let current = if (phone.restored && !stale) || mode == "same" { ID } else { "7A70B21A-2F9D-4F66-81C4-6D21355758D7" };
                        let recovery = !phone.restored && phone.calls.iter().any(|path|path.ends_with("/restore"))
                            && (mode.starts_with("expired-") || mode=="failed-pending") && mode!="expired-no-pending";
                        let mut items = if mode=="discard-backed" {json!([{"idfv":ID},{"idfv":current,"backup_id":format!("snapshot:{current}")}])}
                            else {json!([{"idfv":ID,"backup_id":format!("snapshot:{ID}"),"restorePending":if recovery {json!(1)}else{json!(mode=="pending")},"recoverySource":recovery && mode!="expired-other-pending"}])};
                        if recovery { items.as_array_mut().unwrap().push(json!({"idfv":current,"backup_id":format!("snapshot:{current}"),"restorePending":1,"recoverySource":if mode=="expired-other-pending" {1}else{0}})); }
                        json!({"operation_id":"list-op","method":"list","status":"completed","result":{"bundle_id":BUNDLE,"current_idfv":current,"restore_pending":phone.restored && (mode=="root-pending" || stale),"backups":items}}).to_string().into_bytes()
                    }
                    "/api/app-state/ownership" => json!({"operation_id":"owner-op","method":"ownership","status":"completed","result":{"owner":if phone.released {"phone"}else{"rv"}}}).to_string().into_bytes(),
                    "/api/app-state/stop" => json!({"operation_id":"stop-op","method":"stop","status":"completed","result":{"bundle_id":BUNDLE,"running":false,"main_running":false,"extension_process_count":0}}).to_string().into_bytes(),
                    "/api/app-state/upload" => {
                        assert!(!phone.released); assert_eq!(input["requester"],"rv");
                        let target = if input["part"]=="state" { &mut phone.archive } else { &mut phone.manifest };
                        let offset = input["offset"].as_u64().unwrap() as usize;
                        if offset==0 { target.clear(); } assert_eq!(target.len(),offset);
                        target.extend(STANDARD.decode(input["data"].as_str().unwrap()).unwrap());
                        json!({"ok":true,"received":target.len(),"complete":target.len() as u64==input["total"].as_u64().unwrap()}).to_string().into_bytes()
                    }
                    "/api/app-state/download" => {
                        assert!(input.get("requester").is_none());
                        if input["part"]=="manifest" {
                            if phone.released && mode=="expired-wrong-state" {manifest(&"a".repeat(64),b"other-version")} else {phone.manifest.clone()}
                        } else {phone.archive.clone()}
                    }
                    "/api/app-state/release" => {
                        assert!(!phone.archive.is_empty()); phone.released=true;
                        json!({"operation_id":"release-op","method":"release","status":"completed","result":{"owner":"phone"}}).to_string().into_bytes()
                    }
                    "/api/app-state/restore" => {
                        assert!(phone.released, "restore must follow verified publish and release");
                        let resume=phone.calls.iter().filter(|path|path.ends_with("/restore")).count()>1;
                        assert_eq!(input,json!({"bundle_id":BUNDLE,"backup_id":format!("snapshot:{ID}"),"save_current":!resume && (!mode.starts_with("discard") || mode=="discard-backed")}));
                        json!({"operation_id":if resume {"resume-op"}else{"restore-op"},"method":"restore","status":"running"}).to_string().into_bytes()
                    }
                    "/api/app-state/result" => {
                        let resume=input["operation_id"]=="resume-op";
                        assert!(resume || input["operation_id"]=="restore-op");
                        if mode.starts_with("expired-") && !resume {
                            if mode=="expired-already-active" {phone.restored=true;phone.restored_at=Some(std::time::Instant::now()-std::time::Duration::from_secs(10));}
                            json!({"error":{"code":"operation_unavailable","error_code":"operation_failed","message":"fixture expired"}}).to_string().into_bytes()
                        } else if mode=="failed-pending" && !resume {
                            json!({"operation_id":"restore-op","method":"restore","status":"completed","error":{"error_code":"invalid_archive","state_may_be_partial":true,"outcome_unknown":false},"result":{}}).to_string().into_bytes()
                        } else if mode == "unknown" {
                            json!({"error":"operation result unavailable","error_code":"outcome_unknown","outcome_unknown":true}).to_string().into_bytes()
                        } else if mode == "failure" {
                            json!({"operation_id":"restore-op","method":"restore","status":"completed","error":{"error_code":"operation_failed"},"result":{}}).to_string().into_bytes()
                        } else {
                            phone.restored=true;
                            phone.restored_at.get_or_insert_with(std::time::Instant::now);
                            json!({"operation_id":if resume {"resume-op"}else{"restore-op"},"method":"restore","status":"completed","result":{"bundle_id":BUNDLE,"idfv":if mode=="wrong" {"7A70B21A-2F9D-4F66-81C4-6D21355758D7"}else{ID},"restored":true}}).to_string().into_bytes()
                        }
                    }
                    _ => panic!("unexpected operation {path}"),
                };
                Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(output))))
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
    let command = AppCommand::HandoffBackup {
        activate,
        discard_unbacked_current: mode.starts_with("discard"),
        app_id: id.clone(),
        bundle: BUNDLE.into(),
        backup: format!("snapshot:{ID}"),
        store_root: paths.root.clone(),
        device_id: device,
        operation_id: operation.clone(),
    };
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        execute(&client, &command),
    )
    .await
    .unwrap();
    assert_eq!(
        result.is_ok(),
        !activate
            || [
                "success",
                "discard-unbacked",
                "discard-backed",
                "delayed-restore",
                "slow-preference"
            ]
            .contains(&mode.as_str()),
        "{result:?}"
    );
    if activate && ["delayed-restore", "root-pending"].contains(&mode.as_str()) {
        assert_eq!(
            phone.lock().unwrap().post_restore_reads,
            3,
            "preference visibility gets at most three three-second checks"
        );
    }
    if activate && mode == "slow-preference" {
        let phone = phone.lock().unwrap();
        assert!(
            (1..=2).contains(&phone.post_restore_reads),
            "the 3s/6s checks must cover five-second preference visibility without a third read"
        );
        assert!(phone.restored_at.unwrap().elapsed() >= std::time::Duration::from_secs(5));
        assert_eq!(
            phone
                .calls
                .iter()
                .filter(|path| path.ends_with("/restore"))
                .count(),
            1,
            "visibility checks must not restore a second time"
        );
    }
    if activate && mode == "root-pending" {
        assert!(result.as_ref().unwrap_err().contains("未完成的恢复"));
    }
    if activate && mode == "failure" {
        assert!(result.as_ref().unwrap_err().contains("operation_failed"));
    }
    if activate && mode == "unknown" {
        assert!(result.as_ref().unwrap_err().contains("结果未知"));
    }
    let store = WorkspaceStore::open(&paths).unwrap();
    assert_eq!(
        store.execution(&id).unwrap().mode,
        if result.is_ok() {
            ExecutionMode::Phone
        } else {
            ExecutionMode::ToPhone
        }
    );
    if activate && ["same", "pending"].contains(&mode.as_str()) {
        assert_eq!(phone.lock().unwrap().calls, ["/api/app-state/list"]);
        // Explicitly unchecking must retain the original non-activating path.
        let mut fallback = command.clone();
        if let AppCommand::HandoffBackup { activate, .. } = &mut fallback {
            *activate = false;
        }
        execute(&client, &fallback).await.unwrap();
    }
    if activate && ["failure", "wrong", "root-pending", "unknown"].contains(&mode.as_str()) {
        let before = phone.lock().unwrap().calls.len();
        assert!(execute(&client, &command).await.is_err());
        let observed = phone.lock().unwrap();
        assert!(
            !observed.calls[before..]
                .iter()
                .any(|path| path.ends_with("/restore")
                    || path.ends_with("/upload")
                    || path.ends_with("/release"))
        );
        drop(observed);
        let mut fallback = command.clone();
        if let AppCommand::HandoffBackup { activate, .. } = &mut fallback {
            *activate = false;
        }
        execute(&client, &fallback).await.unwrap();
        assert_eq!(
            WorkspaceStore::open(&paths)
                .unwrap()
                .execution(&id)
                .unwrap()
                .mode,
            ExecutionMode::Phone
        );
    }
    if activate && mode == "success" {
        let before = phone.lock().unwrap().calls.len();
        let receipt = activation_receipt(&paths, &id, &operation).await.unwrap();
        assert_eq!(receipt, Some(Some("restore-op".into())));
        activate_phone_backup(&client, &paths, &id, BUNDLE, &operation, receipt, false)
            .await
            .unwrap();
        assert_eq!(
            &phone.lock().unwrap().calls[before..],
            ["/api/app-state/result", "/api/app-state/list"]
        );
    }
    if mode.starts_with("expired-") || mode == "failed-pending" {
        let before = phone.lock().unwrap().calls.len();
        let retried = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            execute(&client, &command),
        )
        .await
        .unwrap();
        let expected = [
            "expired-pending",
            "failed-pending",
            "expired-already-active",
        ]
        .contains(&mode.as_str());
        assert_eq!(retried.is_ok(), expected, "{mode}: {retried:?}");
        let observed = phone.lock().unwrap();
        assert!(
            !observed.calls[before..]
                .iter()
                .any(|path| path.ends_with("/upload")
                    || path.ends_with("/release")
                    || path.ends_with("/claim"))
        );
        let resumed = expected && mode != "expired-already-active";
        assert_eq!(
            observed.calls[before..]
                .iter()
                .filter(|path| path.ends_with("/restore"))
                .count(),
            usize::from(resumed)
        );
        drop(observed);
        let store = WorkspaceStore::open(&paths).unwrap();
        assert_eq!(
            store.execution(&id).unwrap().mode,
            if expected {
                ExecutionMode::Phone
            } else {
                ExecutionMode::ToPhone
            }
        );
        if resumed {
            assert_eq!(
                store.phone_handoff_activation(&id, &operation).unwrap(),
                Some(Some("resume-op".into()))
            );
        }
    }
    if !activate {
        assert!(
            !phone
                .lock()
                .unwrap()
                .calls
                .iter()
                .any(|path| path.ends_with("/restore") || path.ends_with("/list"))
        );
    }
    server.abort();
}
#[tokio::test]
async fn phone_handoff_activation_restores_only_after_verified_release() {
    activation_case(true, "success").await;
}
#[tokio::test]
async fn phone_handoff_unchecked_keeps_original_path_even_for_active_target() {
    activation_case(false, "same").await;
}
#[tokio::test]
async fn phone_handoff_activation_refuses_same_active_and_pending_before_upload() {
    activation_case(true, "same").await;
    activation_case(true, "pending").await;
}
#[tokio::test]
async fn phone_handoff_activation_failed_or_wrong_identity_never_replays_and_can_be_unchecked() {
    activation_case(true, "failure").await;
    activation_case(true, "wrong").await;
    activation_case(true, "root-pending").await;
    activation_case(true, "unknown").await;
}
#[tokio::test]
async fn phone_handoff_activation_lost_submission_is_not_replayed() {
    let (_dir, paths, id, device) = activation_fixture();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let handoff = store.begin_phone_handoff(&id, device).unwrap();
    store
        .reserve_phone_handoff_activation(&id, &handoff.operation_id)
        .unwrap();
    let (client, calls, server) = live_identity_peer(json!({})).await;
    let receipt = activation_receipt(&paths, &id, &handoff.operation_id)
        .await
        .unwrap();
    let error = activate_phone_backup(
        &client,
        &paths,
        &id,
        BUNDLE,
        &handoff.operation_id,
        receipt,
        false,
    )
    .await
    .unwrap_err();
    assert!(error.contains("结果未知"));
    assert!(calls.lock().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn phone_handoff_discards_only_explicitly_selected_unbacked_current_environment() {
    activation_case(true, "discard-unbacked").await;
    activation_case(true, "discard-backed").await;
}

async fn rv_reset_takeover_case(mode: &str, enabled: bool) {
    let (_dir, paths, id, device) = activation_fixture();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let saved = store.app_state(&id).unwrap().unwrap();
    let (manifest, archive) = (saved.manifest().to_vec(), saved.archive().to_vec());
    let mut auth = store.auth(&id).unwrap().unwrap();
    auth.access_token = "stale-local".into();
    store.save_auth(&id, &auth).unwrap();
    store
        .set_token_source(&id, TokenSource::Phone(Some(device)))
        .unwrap();
    let operation = store.execution(&id).unwrap().operation_id;
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed = calls.clone();
    let mode = mode.to_owned();
    let remote_mode = mode.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let reset = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let claimed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let after_reset_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reset_completed_at = Arc::new(Mutex::new(None::<std::time::Instant>));
        let last_recheck = Arc::new(Mutex::new(None::<std::time::Instant>));
        let service = service_fn(move |request: Request<Incoming>| {
            let (
                mode,
                calls,
                reset,
                claimed,
                manifest,
                archive,
                after_reset_reads,
                reset_completed_at,
                last_recheck,
            ) = (
                remote_mode.clone(),
                observed.clone(),
                reset.clone(),
                claimed.clone(),
                manifest.clone(),
                archive.clone(),
                after_reset_reads.clone(),
                reset_completed_at.clone(),
                last_recheck.clone(),
            );
            async move {
                use std::sync::atomic::Ordering::SeqCst;
                assert_eq!(request.version(), hyper::Version::HTTP_2);
                assert_eq!(request.headers()["authorization"], "Bearer fixture");
                let path = request.uri().path().to_string();
                calls.lock().unwrap().push(path.clone());
                let input: serde_json::Value = serde_json::from_slice(
                    &request.into_body().collect().await.unwrap().to_bytes(),
                )
                .unwrap();
                let body = match path.as_str() {
                    "/api/app-state/list" => {
                        if let Some(completed) = *reset_completed_at.lock().unwrap() {
                            assert!(
                                completed.elapsed() >= std::time::Duration::from_secs(3),
                                "catalog must wait three seconds after native reset completion"
                            );
                        }
                        let read = if reset.load(SeqCst) {
                            Some(after_reset_reads.fetch_add(1, SeqCst))
                        } else {
                            None
                        };
                        if read.is_some_and(|read| {
                            read < if ["delayed", "still-active"].contains(&mode.as_str()) {
                                3
                            } else {
                                1
                            }
                        }) {
                            let mut last = last_recheck.lock().unwrap();
                            if let Some(last) = *last {
                                assert!(last.elapsed() >= std::time::Duration::from_secs(3));
                            }
                            *last = Some(std::time::Instant::now());
                        }
                        let visible = mode != "delayed" || read.is_none_or(|read| read >= 2);
                        let inactive = mode == "inactive"
                            || (reset.load(SeqCst) && mode != "still-active" && visible);
                        json!({"operation_id":"list-op","method":"list","status":"completed","result":{"bundle_id":BUNDLE,
                            "current_idfv":if inactive {"7A70B21A-2F9D-4F66-81C4-6D21355758D7"}else{ID},
                            "backups":[{"idfv":ID,"backup_id":format!("snapshot:{ID}"),"restorePending":mode=="pending"}]}}).to_string().into_bytes()
                    }
                    "/api/app-state/backup_and_reset" => {
                        assert_eq!(input, json!({"bundle_id":BUNDLE,"idfv":ID}));
                        assert!(!claimed.load(SeqCst));
                        if mode == "lost" {
                            reset.store(true, SeqCst);
                            json!({"error":"lost acknowledgement","error_code":"outcome_unknown","outcome_unknown":true}).to_string().into_bytes()
                        } else {
                            json!({"operation_id":"reset-op","method":"backup_and_reset","status":"running"}).to_string().into_bytes()
                        }
                    }
                    "/api/app-state/result" => {
                        assert_eq!(input["operation_id"], "reset-op");
                        if mode == "expired" {
                            reset.store(true, SeqCst);
                            json!({"error":{"code":"operation_unavailable","error_code":"operation_unavailable","message":"The operation result is unavailable or expired."}}).to_string().into_bytes()
                        } else if mode == "failed" {
                            json!({"operation_id":"reset-op","method":"backup_and_reset","status":"completed","error":{"error_code":"operation_failed"},"result":{}}).to_string().into_bytes()
                        } else {
                            reset.store(true, SeqCst);
                            if mode != "wrong" {
                                reset_completed_at
                                    .lock()
                                    .unwrap()
                                    .get_or_insert_with(std::time::Instant::now);
                            }
                            json!({"operation_id":"reset-op","method":"backup_and_reset","status":"completed","result":{"bundle_id":BUNDLE,
                                "previous_idfv":ID,"current_idfv":if mode=="wrong" {ID}else{"7A70B21A-2F9D-4F66-81C4-6D21355758D7"},
                                "backup_id":format!("snapshot:{ID}"),"reset":true,"verified":true}}).to_string().into_bytes()
                        }
                    }
                    "/api/app-state/claim" => {
                        assert!(reset.load(SeqCst) || mode == "inactive");
                        claimed.store(true, SeqCst);
                        json!({"operation_id":"claim-op","method":"claim","status":"completed","result":{"owner":"rv"}}).to_string().into_bytes()
                    }
                    "/api/app-state/download" => {
                        assert!(claimed.load(SeqCst));
                        assert!(input.get("requester").is_none());
                        if input["part"] == "manifest" {
                            manifest
                        } else {
                            archive
                        }
                    }
                    "/api/device/info" => json!({"model":"iPhone14,5","os_version":"16.3"})
                        .to_string()
                        .into_bytes(),
                    _ => panic!("unexpected operation {path}"),
                };
                Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(body))))
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection(hyper_util::rt::TokioIo::new(socket), service)
            .await;
    });
    let client = PhoneHttpClient::new("127.0.0.1", port, "fixture".into()).unwrap();
    let command = AppCommand::TakeoverBackup {
        backup_and_reset_active: enabled,
        app_id: id.clone(),
        bundle: BUNDLE.into(),
        backup: format!("snapshot:{ID}"),
        store_root: paths.root.clone(),
        device_id: device,
        operation_id: operation.clone(),
    };
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        execute(&client, &command),
    )
    .await
    .unwrap();
    let success =
        mode == "inactive" || (enabled && ["success", "delayed"].contains(&mode.as_str()));
    assert_eq!(result.is_ok(), success, "{mode}: {result:?}");
    let store = WorkspaceStore::open(&paths).unwrap();
    assert_eq!(
        store.auth(&id).unwrap().unwrap().access_token,
        if success { "latest" } else { "stale-local" }
    );
    assert_eq!(
        store.token_source(&id).unwrap(),
        if success {
            TokenSource::Rv
        } else {
            TokenSource::Phone(Some(device))
        }
    );
    if success {
        let observed = calls.lock().unwrap();
        if mode == "inactive" {
            assert!(
                !observed
                    .iter()
                    .any(|path| path.ends_with("backup_and_reset"))
            );
        } else {
            let reset = observed
                .iter()
                .position(|path| path.ends_with("backup_and_reset"))
                .unwrap();
            let claim = observed
                .iter()
                .position(|path| path.ends_with("claim"))
                .unwrap();
            let download = observed
                .iter()
                .position(|path| path.ends_with("download"))
                .unwrap();
            assert!(reset < claim && claim < download);
        }
        drop(observed);
        if mode == "success" {
            let before = calls.lock().unwrap().len();
            prepare_rv_takeover_backup(&client, &id, BUNDLE, false)
                .await
                .unwrap();
            assert_eq!(&calls.lock().unwrap()[before..], ["/api/app-state/list"]);
        }
    } else {
        assert!(
            !calls
                .lock()
                .unwrap()
                .iter()
                .any(|path| path.ends_with("claim") || path.ends_with("download"))
        );
        let before = calls.lock().unwrap().len();
        if ["wrong", "lost", "expired"].contains(&mode.as_str()) {
            // The prior call lost its acknowledgement (or its result could not
            // be trusted), but the phone is now inactive. A user retry reads
            // the catalogue and continues without observing the old task ID.
            execute(&client, &command).await.unwrap();
            let calls = calls.lock().unwrap();
            let retried = &calls[before..];
            assert_eq!(retried.first().unwrap(), "/api/app-state/list");
            assert!(
                !retried
                    .iter()
                    .any(|path| path.ends_with("backup_and_reset") || path.ends_with("result"))
            );
            assert!(retried.iter().any(|path| path.ends_with("claim")));
        } else if mode == "failed" {
            assert!(execute(&client, &command).await.is_err());
            assert_eq!(
                &calls.lock().unwrap()[before..],
                [
                    "/api/app-state/list",
                    "/api/app-state/backup_and_reset",
                    "/api/app-state/result"
                ]
            );
        }
    }
    server.abort();
}
#[tokio::test]
async fn rv_takeover_backup_reset_precedes_claim_and_adopts_latest_phone_credentials() {
    rv_reset_takeover_case("success", true).await;
}
#[tokio::test]
async fn rv_takeover_inactive_target_skips_backup_and_reset() {
    rv_reset_takeover_case("inactive", true).await;
}
#[tokio::test]
async fn rv_takeover_readonly_probe_cannot_reset_an_active_target() {
    rv_reset_takeover_case("success", false).await;
    rv_reset_takeover_case("inactive", false).await;
}
#[tokio::test]
async fn rv_takeover_reset_failure_wrong_identity_and_pending_never_claim() {
    for mode in ["failed", "wrong", "still-active", "pending", "lost"] {
        rv_reset_takeover_case(mode, true).await;
    }
}

#[tokio::test]
async fn rv_takeover_waits_for_inactive_catalog_after_verified_reset_before_claim() {
    rv_reset_takeover_case("delayed", true).await;
}

#[tokio::test]
async fn phone_handoff_waits_for_restored_catalog_to_settle_before_completion() {
    activation_case(true, "delayed-restore").await;
}

#[test]
fn handoff_recheck_accepts_native_bool_or_zero_one_pending_flags_only() {
    for (value, expected) in [
        (json!(false), false),
        (json!(true), true),
        (json!(0), false),
        (json!(1), true),
        (serde_json::Value::Null, false),
    ] {
        assert_eq!(pending_flag(&value).unwrap(), expected);
    }
    for invalid in [json!("false"), json!(2), json!(-1), json!({})] {
        assert!(pending_flag(&invalid).is_err());
    }
}

#[tokio::test]
async fn expired_or_failed_restore_resumes_only_matching_pending_source_without_backup_or_upload() {
    for mode in [
        "expired-pending",
        "failed-pending",
        "expired-already-active",
        "expired-other-pending",
        "expired-wrong-state",
        "expired-no-pending",
    ] {
        activation_case(true, mode).await;
    }
}
#[test]
fn unavailable_restore_uses_machine_code_even_with_generic_error_code() {
    let error = zxtouch::Error::Rejected {
        status: 500,
        body: json!({"error":{"error_code":"operation_failed","code":"operation_unavailable","message":"arbitrary locale"}}),
    };
    assert!(restore_result_unavailable(&error));
    assert!(!restore_result_unavailable(&zxtouch::Error::Rejected {
        status: 500,
        body: json!({"error":{"error_code":"operation_failed","message":"The operation result is unavailable or expired."}})
    }));
}

#[tokio::test]
async fn rv_takeover_retry_after_service_restart_does_not_query_expired_reset_id() {
    rv_reset_takeover_case("expired", true).await;
}

#[tokio::test]
async fn phone_handoff_activation_waits_for_async_active_preference_after_five_seconds() {
    activation_case(true, "slow-preference").await;
}
