use super::*;
use tokio::net::TcpListener;

use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::sync::oneshot;
use tokio::{io::AsyncWriteExt, net::TcpStream};
struct TestStream {
    packets: mpsc::Receiver<(String, Value, oneshot::Sender<Value>)>,
    pending: Option<oneshot::Sender<Value>>,
    connection: tokio::task::JoinHandle<()>,
}
impl Drop for TestStream {
    fn drop(&mut self) {
        if self.pending.is_some() {
            self.connection.abort();
        }
    }
}
impl TestStream {
    fn new(socket: TcpStream) -> Self {
        let (send, packets) = mpsc::channel(4);
        let connection = tokio::spawn(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let send = send.clone();
                async move {
                    assert_eq!(request.version(), hyper::Version::HTTP_2);
                    assert!(
                        request.headers()["authorization"]
                            .to_str()
                            .unwrap()
                            .starts_with("Bearer ")
                    );
                    let path = request.uri().path().to_string();
                    let bytes = request.into_body().collect().await.unwrap().to_bytes();
                    let value = serde_json::from_slice(&bytes).unwrap();
                    let (reply, result) = oneshot::channel::<Value>();
                    send.send((path, value, reply)).await.unwrap();
                    let value = result
                        .await
                        .unwrap_or_else(|_| json!({"error":"disconnected"}));
                    let status = if value["error"].is_null() { 200 } else { 400 };
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(status)
                            .header("content-type", "application/json")
                            .body(Full::new(hyper::body::Bytes::from(value.to_string())))
                            .unwrap(),
                    )
                }
            });
            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(socket), service)
                .await;
        });
        Self {
            packets,
            pending: None,
            connection,
        }
    }
    async fn read_line(&mut self, _: &mut String) -> std::io::Result<usize> {
        let value = tokio::time::timeout(Duration::from_millis(200), self.packets.recv()).await;
        assert!(!matches!(value, Ok(Some(_))), "unexpected HTTP request");
        Ok(0)
    }
}
async fn packet(stream: &mut TestStream) -> (u8, Value) {
    let (path, body, reply) = stream.packets.recv().await.unwrap();
    stream.pending = Some(reply);
    if path == "/api/control/authorize" {
        return (33, json!({"op":0}));
    }
    let (module, method) = if let Some(method) = path.strip_prefix("/api/apple/") {
        (31, method)
    } else {
        (
            32,
            path.strip_prefix("/api/app-state/")
                .expect("named native route"),
        )
    };
    let request = if matches!(method, "result" | "submit_code" | "cancel_challenge") {
        let mut body = body;
        body["action"] = json!(method);
        body
    } else {
        json!({"action":"invoke", "method":method, "params":body})
    };
    (module, request)
}
async fn reply(stream: &mut TestStream, value: Value) {
    let value = if value["version"] == 1 {
        json!({"ok":true})
    } else {
        value
    };
    stream.pending.take().unwrap().send(value).unwrap();
}
async fn reconnect(_listener: &TcpListener, mut socket: TestStream) -> TestStream {
    // Reauthorize a new operation on the same multiplexed connection.
    let (module, auth) = packet(&mut socket).await;
    assert_eq!(module, 33);
    assert_eq!(auth["op"], 0);
    reply(&mut socket, json!({"ok":true})).await;
    socket
}

async fn next(events: &mut mpsc::Receiver<FunctionEvent>) -> FunctionEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn successful_icloud_login_triggers_the_existing_account_query() {
    for (method, status, outcome, error, expected) in [
        ("enableICloud", "completed", "succeeded", false, true),
        ("enableICloud", "running", "succeeded", false, false),
        ("enableICloud", "completed", "failed", false, false),
        ("enableICloud", "completed", "unknown", false, false),
        ("enableICloud", "completed", "succeeded", true, false),
        ("signInAppStore", "completed", "succeeded", false, false),
    ] {
        let mut runtime = FunctionRuntime::new("127.0.0.1".into(), Some(6000), true);
        runtime.endpoint = Some(ControlEndpoint { version: 2, port: 6000, token: "a".repeat(64) });
        runtime.http_client = Some(crate::phone_http::PhoneHttpClient::new("127.0.0.1", 6000, "test".into()).unwrap());
        runtime.account_refresh_pending = true;
        let (sender, mut commands) = mpsc::channel(8);
        runtime.workers.insert("apple-query".into(), sender);
        let mut record = json!({"operation_id":"login", "method":method, "status":status, "result":{"outcome":outcome}});
        if error { record["error"] = json!({"code":8}); }
        runtime.events.try_send(FunctionEvent::ForOperation { id:"cloud-login".into(), event:Box::new(FunctionEvent::State {task:31,record}) }).unwrap();
        let published = std::cell::RefCell::new(Vec::new());
        runtime.advance(&|event| published.borrow_mut().push(event));
        assert_eq!(published.borrow().len(), 1);
        if expected {
            assert!(matches!(commands.try_recv().unwrap(), FunctionCommand::Invoke {id,text} if id=="apple-query" && text.is_empty()));
        }
        assert!(commands.try_recv().is_err());
    }
}

#[tokio::test]
async fn apple_query_persists_profile_before_publishing_result_and_reports_local_failures() {
    let dir = tempfile::tempdir().unwrap();
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    let mut store = rv_core::workspace::WorkspaceStore::open(&paths).unwrap();
    store.prepare_apple_login("profile@example.test", "Original123", None, None, &json!({})).unwrap();
    let ctx = apple_accounts::Context::at(paths.clone(), Some("device-a".into()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1", listener.local_addr().unwrap().port(), "test".into(),
    ).unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(apple_accounts::run(client, rx, events, ctx));
    assert!(matches!(next(&mut states).await, FunctionEvent::Available(true)));
    let mut socket = None;
    for (index, target, email_owner, expected) in [
        (0, "profile@example.test", "profile@example.test", "saved"),
        (1, "profile@example.test", "other@example.test", "failed"),
        (2, "unknown@example.test", "unknown@example.test", "account_not_registered"),
    ] {
        commands.send(FunctionCommand::Invoke { id: "apple-query".into(), text: String::new() }).await.unwrap();
        if socket.is_none() {
            socket = Some(TestStream::new(listener.accept().await.unwrap().0));
        }
        let socket = socket.as_mut().unwrap();
        assert_eq!(packet(socket).await.0, 33);
        reply(socket, json!({"ok":true})).await;
        let (_, query) = packet(socket).await;
        assert_eq!(query["method"], "queryState");
        let result = json!({"apple_settings":{"status":"signed_in","apple_id":target,
            "name":{"status":"available","data":{"apple_id":target,"first_name":"First","middle_name":"","last_name":"Last"}},
            "email":{"status":"available","data":{"apple_id":email_owner,"primary_email":target,"reachable_emails":["contact@example.test"],"forwarding_email":"contact@example.test"}}}});
        reply(socket, json!({"operation_id":format!("profile-{index}"),"method":"queryState","status":"completed","result":result})).await;
        loop {
            match next(&mut states).await {
                FunctionEvent::State { record, .. } if record["status"] == "completed" => {
                    assert!(record.get("error").is_none(), "a local save failure must not change the native query outcome");
                    assert_eq!(record["local_storage"]["apple_profile"], expected);
                    let saved = store.apple_account("profile@example.test").unwrap().unwrap();
                    assert_eq!(saved.params["apple_profile"]["email"]["data"]["forwarding_email"], "contact@example.test");
                    assert_eq!(saved.password, "Original123");
                    assert_eq!(store.apple_accounts().unwrap().len(), 1);
                    break;
                }
                FunctionEvent::Error(error) | FunctionEvent::Uncertain(error) => panic!("{error}"),
                _ => (),
            }
        }
    }
    actor.abort();
}

#[tokio::test]
async fn resume_authorization_failure_keeps_unknown_and_allows_explicit_requery() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "test".into(),
    )
    .unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(8);
    let actor = tokio::spawn(worker(client, rx, events));
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    commands
        .send(FunctionCommand::Resume {
            task: 32,
            operation_id: "original".into(),
        })
        .await
        .unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = TestStream::new(socket);
    assert_eq!(packet(&mut socket).await.0, 33);
    reply(&mut socket, json!({"error":"unauthorized"})).await;
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Uncertain(_)
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(1100), socket.packets.recv())
            .await
            .is_err(),
        "failed query must not retry in background"
    );
    commands
        .send(FunctionCommand::Resume {
            task: 32,
            operation_id: "original".into(),
        })
        .await
        .unwrap();
    assert_eq!(packet(&mut socket).await.0, 33);
    reply(&mut socket, json!({"ok":true})).await;
    let (task, query) = packet(&mut socket).await;
    assert_eq!(task, 32);
    assert_eq!(query, json!({"action":"result","operation_id":"original"}));
    reply(
        &mut socket,
        json!({"operation_id":"original","method":"list","status":"completed","result":{}}),
    )
    .await;
    assert!(
        matches!(next(&mut states).await, FunctionEvent::State { task:32, record } if record["status"] == "completed")
    );
    actor.abort();
}

#[tokio::test]
async fn challenge_fetches_once_and_never_replays_login() {
    challenge_flow(false, false, false).await;
}
#[tokio::test]
async fn automatic_code_rejection_is_reported() {
    challenge_flow(true, false, false).await;
}
#[tokio::test]
async fn challenge_retries_code_link_until_code_arrives() {
    tokio::time::timeout(Duration::from_secs(12), challenge_flow(false, true, false))
        .await
        .unwrap();
}
#[tokio::test]
async fn challenge_manual_fetch_bypasses_retry_delay() {
    tokio::time::timeout(Duration::from_secs(12), challenge_flow(false, true, true))
        .await
        .unwrap();
}
async fn challenge_flow(reject: bool, delayed_code: bool, manual_retry: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://127.0.0.1:{}/get?id=123",
        http.local_addr().unwrap().port()
    );
    let http_task = tokio::spawn(async move {
        if delayed_code {
            let (mut stream, _) = http.accept().await.unwrap();
            let mut request = [0; 4096];
            use tokio::io::AsyncReadExt;
            stream.read(&mut request).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await
                .unwrap();
        }
        let (mut stream, _) = tokio::time::timeout(
            Duration::from_secs(if manual_retry { 2 } else { 6 }),
            http.accept(),
        )
        .await
        .unwrap()
        .unwrap();
        let mut buffer = [0; 4096];
        use tokio::io::AsyncReadExt;
        let count = stream.read(&mut buffer).await.unwrap();
        assert!(
            std::str::from_utf8(&buffer[..count])
                .unwrap()
                .starts_with("GET /get?id=123 ")
        );
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"code\":\"012345\"}").await.unwrap();
    });
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        let (task, auth) = packet(&mut socket).await;
        assert_eq!(task, 33);
        assert_eq!(auth["op"], 0);
        reply(
            &mut socket,
            json!({"version":1,"op":0,"id":0,"status":0,"payload":{"ok":true}}),
        )
        .await;
        let (task, invoke) = packet(&mut socket).await;
        assert_eq!(task, 31);
        assert_eq!(invoke["method"], "signInAppStore");
        assert!(
            !invoke["params"]
                .as_object()
                .unwrap()
                .contains_key("code_url")
        );
        reply(
            &mut socket,
            json!({"operation_id":"operation-1","method":"signInAppStore","status":"running"}),
        )
        .await;
        socket = reconnect(&listener, socket).await;
        let (_, query) = packet(&mut socket).await;
        assert_eq!(query["action"], "result");
        reply(&mut socket,json!({"operation_id":"operation-1","method":"signInAppStore","status":"requires_verification_code","challenge":{"challenge_id":"challenge-1"}})).await;
        let submit = loop {
            socket = reconnect(&listener, socket).await;
            let (_, request) = packet(&mut socket).await;
            if delayed_code && request["action"] == "result" {
                reply(&mut socket,json!({"operation_id":"operation-1","method":"signInAppStore","status":"requires_verification_code","challenge":{"challenge_id":"challenge-1"}})).await;
            } else {
                break request;
            }
        };
        assert_eq!(submit["action"], "submit_code");
        assert_eq!(submit["code"], "012345");
        if reject {
            reply(&mut socket, json!({"error":{"code":"code_rejected"}})).await;
            // Repeated challenge is never fetched/submitted automatically again.
            socket = reconnect(&listener, socket).await;
            let (_, query) = packet(&mut socket).await;
            assert_eq!(query["action"], "result");
            reply(&mut socket,json!({"operation_id":"operation-1","method":"signInAppStore","status":"requires_verification_code","challenge":{"challenge_id":"challenge-1"}})).await;
        } else {
            reply(
                &mut socket,
                json!({"operation_id":"operation-1","accepted":true}),
            )
            .await;
            socket = reconnect(&listener, socket).await;
            let (_, query) = packet(&mut socket).await;
            assert_eq!(query["action"], "result");
            reply(&mut socket,json!({"operation_id":"operation-1","method":"signInAppStore","status":"completed","result":{"outcome":"succeeded"}})).await;
        }
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    // No HTTP call occurs before the native challenge.
    commands
        .send(FunctionCommand::Invoke {
            id: "store-login".into(),
            text: format!("account@example.test----secret----{url}"),
        })
        .await
        .unwrap();
    loop {
        match next(&mut states).await {
            FunctionEvent::CodeFetchWaiting { .. } if manual_retry => {
                commands.send(FunctionCommand::FetchCode).await.unwrap();
            }
            FunctionEvent::CodeFetched(code) if manual_retry => {
                commands
                    .send(FunctionCommand::SubmitCode {
                        operation_id: "operation-1".into(),
                        challenge_id: "challenge-1".into(),
                        code,
                    })
                    .await
                    .unwrap();
            }
            FunctionEvent::Error(e) if reject => {
                assert!(e.contains("code_rejected"));
                break;
            }
            FunctionEvent::State { record, .. } if !reject && record["status"] == "completed" => {
                break;
            }
            FunctionEvent::Uncertain(e) => panic!("{e}"),
            _ => {}
        }
    }
    http_task.await.unwrap();
    peer.await.unwrap();
    actor.abort();
}

#[tokio::test]
async fn resumed_worker_requires_query_before_code_submission() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "b".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        packet(&mut socket).await;
        reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
        let (_, query) = packet(&mut socket).await;
        assert_eq!(query["action"], "result");
        assert_eq!(query["operation_id"], "old-operation");
        reply(&mut socket,json!({"operation_id":"old-operation","method":"signInAppStore","status":"requires_verification_code","challenge":{"challenge_id":"challenge"}})).await;
        socket = reconnect(&listener, socket).await;
        let (_, submit) = packet(&mut socket).await;
        assert_eq!(submit["action"], "submit_code");
        reply(
            &mut socket,
            json!({"operation_id":"old-operation","accepted":true}),
        )
        .await;
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    commands
        .send(FunctionCommand::SubmitCode {
            operation_id: "old-operation".into(),
            challenge_id: "challenge".into(),
            code: "012345".into(),
        })
        .await
        .unwrap();
    assert!(matches!(next(&mut states).await, FunctionEvent::Error(_)));
    commands
        .send(FunctionCommand::Resume {
            task: 31,
            operation_id: "old-operation".into(),
        })
        .await
        .unwrap();
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::State { .. }
    ));
    commands
        .send(FunctionCommand::SubmitCode {
            operation_id: "old-operation".into(),
            challenge_id: "challenge".into(),
            code: "012345".into(),
        })
        .await
        .unwrap();
    peer.await.unwrap();
    actor.abort();
}

#[test]
fn native_unknown_is_distinct_from_a_finished_partial_failure() {
    assert!(uncertain_result(
        31,
        &json!({"error":{"domain":"org.trollvnc.apple","code":6}})
    ));
    assert!(!uncertain_result(
        31,
        &json!({"error":{"domain":"Accounts","code":6}})
    ));
    assert!(!uncertain_result(
        32,
        &json!({"error":{"domain":"TVAppStateServices","code":3}})
    ));
    assert!(!uncertain_result(
        32,
        &json!({"status":"completed","progress":{"phase":"restore","stage":"copy"},"error":{"domain":"TVAppStateServices","code":2,"state_may_be_partial":true}})
    ));
    assert!(uncertain_result(
        32,
        &json!({"status":"completed","error":{"domain":"TVAppStateServices","code":4,"state_may_be_partial":true}})
    ));
    assert!(uncertain_result(
        31,
        &json!({"error":{"code":"missing_result"}})
    ));
    assert!(accepted_code(&json!({"operation_id":"wrong","accepted":true}), "expected").is_err());
}

#[tokio::test]
async fn next_operation_reauthorizes_on_shared_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        for id in ["first", "second"] {
            let (task, auth) = packet(&mut socket).await;
            assert_eq!(task, 33);
            assert_eq!(auth["op"], 0);
            reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
            let (task, invoke) = packet(&mut socket).await;
            assert_eq!(task, 31);
            assert_eq!(invoke["action"], "invoke");
            reply(
                &mut socket,
                json!({"operation_id":id,"method":"queryState","status":"completed","result":{}}),
            )
            .await;
            // The next operation reuses this connection.
        }
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    for id in ["first", "second"] {
        commands
            .send(FunctionCommand::Invoke {
                id: "apple-query".into(),
                text: String::new(),
            })
            .await
            .unwrap();
        match next(&mut states).await {
            FunctionEvent::State { record, .. } => assert_eq!(record["operation_id"], id),
            event => panic!("unexpected event: {event:?}"),
        }
    }
    peer.await.unwrap();
    actor.abort();
}

#[tokio::test]
async fn logout_resolves_phone_cloud_on_short_sockets_before_one_write() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        assert_eq!(packet(&mut socket).await.0, 33);
        reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
        assert_eq!(
            packet(&mut socket).await,
            (
                31,
                json!({"action":"invoke","method":"queryAccountState","params":{}})
            )
        );
        reply(
            &mut socket,
            json!({"operation_id":"read","method":"queryAccountState","status":"running"}),
        )
        .await;
        socket = reconnect(&listener, socket).await;
        assert_eq!(
            packet(&mut socket).await,
            (31, json!({"action":"result","operation_id":"read"}))
        );
        reply(
            &mut socket,
            json!({"operation_id":"read","method":"queryAccountState","status":"completed","result":{
                "icloud":{"status":"signed_in","account":{"apple_id":"cloud@example.test"}},
                "app_store":{"status":"signed_in","account":{"apple_id":"store@example.test"}}
            }}),
        )
        .await;
        socket = reconnect(&listener, socket).await;
        assert_eq!(
            packet(&mut socket).await,
            (
                31,
                json!({"action":"invoke","method":"signOutICloud","params":{"apple_id":"cloud@example.test","local_data_policy":"keep"}})
            )
        );
        reply(&mut socket, json!({"operation_id":"logout","method":"signOutICloud","status":"completed","result":{"outcome":"succeeded"}})).await;
        let mut line = String::new();
        assert_eq!(socket.read_line(&mut line).await.unwrap(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), listener.accept())
                .await
                .is_err(),
            "must not replay logout"
        );
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    commands
        .send(FunctionCommand::Invoke {
            id: "cloud-logout".into(),
            text: "本机数据=保留".into(),
        })
        .await
        .unwrap();
    assert!(
        matches!(next(&mut states).await, FunctionEvent::State { record, .. } if record["operation_id"] == "logout")
    );
    peer.await.unwrap();
    actor.abort();
}

#[tokio::test]
async fn absent_cloud_never_submits_logout_or_falls_back_to_store() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        assert_eq!(packet(&mut socket).await.0, 33);
        reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
        assert_eq!(packet(&mut socket).await.1["method"], "queryAccountState");
        reply(
            &mut socket,
            json!({"operation_id":"read","method":"queryAccountState","status":"completed","result":{
                "icloud":{"status":"not_signed_in","account":null},
                "app_store":{"status":"signed_in","account":{"apple_id":"store@example.test"}}
            }}),
        )
        .await;
        let mut line = String::new();
        assert_eq!(socket.read_line(&mut line).await.unwrap(), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), listener.accept())
                .await
                .is_err()
        );
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    commands
        .send(FunctionCommand::Invoke {
            id: "cloud-logout".into(),
            text: "本机数据=移除".into(),
        })
        .await
        .unwrap();
    assert!(
        matches!(next(&mut states).await, FunctionEvent::Error(message) if message.contains("未登录 iCloud"))
    );
    peer.await.unwrap();
    actor.abort();
}

#[tokio::test]
async fn query_followup_rechecks_bound_account_before_exactly_one_mutation() {
    for matching in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (commands, rx) = mpsc::channel(8);
        let (events, mut states) = mpsc::channel(32);
        let actor = tokio::spawn(worker(
            crate::phone_http::PhoneHttpClient::new(
                "127.0.0.1",
                listener.local_addr().unwrap().port(),
                "a".repeat(64),
            )
            .unwrap(),
            rx,
            events,
        ));
        let peer = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = TestStream::new(socket);
            assert_eq!(packet(&mut socket).await.0, 33);
            reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
            assert_eq!(packet(&mut socket).await.1["method"], "queryAccountState");
            let current = if matching {
                "original@example.test"
            } else {
                "changed@example.test"
            };
            reply(
                &mut socket,
                json!({"operation_id":"read","method":"queryAccountState","status":"completed","result":{
                    "icloud":{"status":"signed_in","account":{"apple_id":current}},
                    "identity":{"status":"signed_in","account":{"apple_id":current}}
                }}),
            )
            .await;
            if matching {
                socket = reconnect(&listener, socket).await;
                assert_eq!(
                    packet(&mut socket).await,
                    (
                        31,
                        json!({"action":"invoke","method":"stopUsingAppleID",
                    "params":{"apple_id":"original@example.test","bundle_id":"fr.vinted"}})
                    )
                );
                reply(&mut socket, json!({"operation_id":"stop","method":"stopUsingAppleID","status":"completed","result":{"outcome":"succeeded"}})).await;
            }
            let mut line = String::new();
            assert_eq!(socket.read_line(&mut line).await.unwrap(), 0);
            assert!(
                tokio::time::timeout(Duration::from_millis(300), listener.accept())
                    .await
                    .is_err(),
                "unexpected mutation or replay"
            );
        });
        assert!(matches!(
            next(&mut states).await,
            FunctionEvent::Available(true)
        ));
        commands
            .send(FunctionCommand::InvokeForAccount {
                id: "authorization-stop".into(),
                text: "App=fr.vinted".into(),
                apple_id: "original@example.test".into(),
            })
            .await
            .unwrap();
        let event = next(&mut states).await;
        if matching {
            assert!(
                matches!(event, FunctionEvent::State {record,..} if record["operation_id"] == "stop")
            );
        } else {
            assert!(
                matches!(event, FunctionEvent::Error(message) if message.contains("账户已改变"))
            );
        }
        peer.await.unwrap();
        actor.abort();
    }
}

#[tokio::test]
async fn email_verification_supplies_native_challenge_without_user_identifiers() {
    email_flow(false).await;
}

#[tokio::test]
async fn resumed_email_addition_restores_challenge_before_code_only_submission() {
    email_flow(true).await;
}

async fn email_flow(resumed: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        for method in [
            if resumed { "" } else { "queryAccountState" },
            "beginAddingContactEmail",
            "queryAccountState",
            "verifyContactEmail",
        ] {
            if method.is_empty() {
                continue;
            }
            assert_eq!(packet(&mut socket).await.0, 33);
            reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
            let (task, request) = packet(&mut socket).await;
            assert_eq!(task, 31);
            if resumed && method == "beginAddingContactEmail" {
                assert_eq!(
                    request,
                    json!({"action":"result","operation_id":"beginAddingContactEmail"})
                );
            } else {
                assert_eq!(request["method"], method);
            }
            let result = match method {
                "queryAccountState" => json!({
                    "icloud":{"status":"signed_in","account":{"apple_id":"phone@example.test"}},
                    "identity":{"status":"signed_in","account":{"apple_id":"phone@example.test"}}
                }),
                "beginAddingContactEmail" => {
                    if !resumed {
                        assert_eq!(
                            request["params"],
                            json!({"apple_id":"phone@example.test","email":"contact@example.test"})
                        );
                    }
                    json!({"outcome":"requires_email_verification","challenge_id":"native-challenge","expires_in":300})
                }
                "verifyContactEmail" => {
                    assert_eq!(
                        request["params"],
                        json!({"apple_id":"phone@example.test","challenge_id":"native-challenge","code":"012345"})
                    );
                    json!({"outcome":"succeeded"})
                }
                _ => unreachable!(),
            };
            reply(
                &mut socket,
                json!({"operation_id":method,"method":method,"status":"completed","result":result}),
            )
            .await;
        }
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    for (id, text, method) in [
        (
            "email-add",
            "邮箱=contact@example.test",
            "beginAddingContactEmail",
        ),
        ("email-verify", "验证码=012345", "verifyContactEmail"),
    ] {
        commands
            .send(if resumed && id == "email-add" {
                FunctionCommand::Resume {
                    task: 31,
                    operation_id: "beginAddingContactEmail".into(),
                }
            } else {
                FunctionCommand::Invoke {
                    id: id.into(),
                    text: text.into(),
                }
            })
            .await
            .unwrap();
        assert!(
            matches!(next(&mut states).await, FunctionEvent::State { record, .. } if record["method"] == method)
        );
    }
    peer.await.unwrap();
    actor.abort();
}

struct MockMailboxProvider;
struct MockMailbox;
impl mailbox::MailboxProvider for MockMailboxProvider {
    fn validate(&self, _: &mailbox::Credentials) -> Result<(), String> {
        Ok(())
    }
    fn prepare(
        &self,
        credentials: mailbox::Credentials,
    ) -> futures_util::future::BoxFuture<'_, Result<Box<dyn mailbox::CodeMailbox>, String>> {
        Box::pin(async move {
            assert_eq!(credentials.email, "demo@outlook.com");
            assert_eq!(credentials.refresh_token.as_str(), "test-refresh");
            Ok(Box::new(MockMailbox) as Box<dyn mailbox::CodeMailbox>)
        })
    }
}
impl mailbox::CodeMailbox for MockMailbox {
    fn arm(&mut self) -> futures_util::future::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn poll(&mut self) -> futures_util::future::BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(async { Ok(Some("012345".into())) })
    }
}
#[tokio::test]
async fn oauth_email_addition_verifies_once_without_exposing_material_to_phone() {
    automatic_email_flow(false, false).await;
}
#[tokio::test]
async fn oauth_email_verification_disconnect_is_uncertain_and_never_replays() {
    automatic_email_flow(true, false).await;
}
#[tokio::test]
async fn oauth_email_does_not_verify_after_phone_account_changes() {
    automatic_email_flow(false, true).await;
}
async fn automatic_email_flow(disconnect: bool, changed: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker_with_provider(
        crate::phone_http::PhoneHttpClient::new("127.0.0.1", endpoint.port, endpoint.token)
            .unwrap(),
        rx,
        events,
        &MockMailboxProvider,
    ));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        for (index, method) in [
            "queryAccountState",
            "queryAccountState",
            "beginAddingContactEmail",
            "queryAccountState",
            "verifyContactEmail",
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(packet(&mut socket).await.0, 33);
            reply(&mut socket, json!({"version":1,"op":0,"id":0,"status":0})).await;
            let (_, request) = packet(&mut socket).await;
            assert_eq!(request["method"], method);
            let result = match method {
                "queryAccountState" => {
                    json!({"icloud":{"status":"signed_in","account":{"apple_id":"phone@example.test"}},"identity":{"status":"signed_in","account":{"apple_id":"phone@example.test"}}})
                }
                "beginAddingContactEmail" => {
                    assert_eq!(
                        request["params"],
                        json!({"apple_id":"phone@example.test","email":"demo@outlook.com"})
                    );
                    json!({"outcome":"requires_email_verification","challenge_id":"native-challenge","expires_in":300})
                }
                "verifyContactEmail" => {
                    assert_eq!(
                        request["params"],
                        json!({"apple_id":"phone@example.test","challenge_id":"native-challenge","code":"012345"})
                    );
                    if disconnect {
                        drop(socket);
                        break;
                    }
                    json!({"outcome":"succeeded"})
                }
                _ => unreachable!(),
            };
            let result = if changed && index == 3 {
                json!({"icloud":{"status":"signed_in","account":{"apple_id":"other@example.test"}},"identity":{"status":"signed_in","account":{"apple_id":"other@example.test"}}})
            } else {
                result
            };
            reply(
                &mut socket,
                json!({"operation_id":method,"method":method,"status":"completed","result":result}),
            )
            .await;
            if changed && index == 3 {
                break;
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), listener.accept())
                .await
                .is_err(),
            "mutation must never replay"
        );
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    commands.send(FunctionCommand::Invoke {id:"email-add".into(),text:"demo@outlook.com----test-password----00000000-0000-4000-8000-000000000001----test-refresh".into()}).await.unwrap();
    let mut fetching = false;
    let mut received_code = false;
    loop {
        match next(&mut states).await {
            FunctionEvent::Progress(message) => {
                fetching |= message.contains("验证码");
            }
            FunctionEvent::VerificationCodeReceived(code) => {
                assert_eq!(code, "012345");
                received_code = true;
            }
            FunctionEvent::State { record, .. } if record["method"] == "verifyContactEmail" => {
                assert!(!disconnect);
                assert_eq!(record["result"]["outcome"], "succeeded");
                break;
            }
            FunctionEvent::Uncertain(_) => {
                assert!(disconnect);
                break;
            }
            FunctionEvent::Error(error) => {
                assert!(
                    changed && error.contains("账户已改变"),
                    "unexpected error: {error}"
                );
                break;
            }
            _ => (),
        }
    }
    assert!(fetching);
    assert!(received_code);
    peer.await.unwrap();
    actor.abort();
}

#[tokio::test]
async fn injected_shared_client_does_not_enable_unconfigured_or_view_only_functions() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    for allowed in [false, true] {
        let mut runtime = FunctionRuntime::new("127.0.0.1".into(), None, allowed);
        runtime.set_http_client(Some(
            crate::phone_http::PhoneHttpClient::new(
                "127.0.0.1",
                endpoint.port,
                endpoint.token.clone(),
            )
            .unwrap(),
        ));
        if !allowed {
            runtime.configure(&crate::AppCapabilities {
                control: true,
                zx_control: Some(endpoint.clone()),
                ..Default::default()
            });
        }
        let errors = std::cell::Cell::new(0);
        for command in [
            FunctionCommand::Invoke {
                id: "store-login".into(),
                text: "test@example.com----secret".into(),
            },
            FunctionCommand::RefreshAccountState,
            FunctionCommand::ReadEmailCode {
                text: "mail@outlook.com".into(),
            },
        ] {
            runtime.command(command, &|event| {
                assert!(matches!(event, FunctionEvent::Error(_)));
                errors.set(errors.get() + 1);
            });
        }
        assert_eq!(errors.get(), 3);
        assert!(runtime.workers.is_empty());
        assert!(runtime.tasks.is_empty());
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn independent_function_finishes_while_another_socket_waits() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = ControlEndpoint {
        version: 2,
        port: listener.local_addr().unwrap().port(),
        token: "a".repeat(64),
    };
    let (entered, mut waiting) = mpsc::channel(1);
    let server = tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let entered = entered.clone();
            tokio::spawn(async move {
                let handler = service_fn(move |request: Request<Incoming>| {
                    let entered = entered.clone();
                    async move {
                        let value = match request.uri().path() {
                            "/api/control/authorize" => json!({"ok":true}),
                            "/api/apple/signInAppStore" => {
                                entered.send(()).await.unwrap();
                                std::future::pending::<Value>().await
                            }
                            "/api/apple/queryAccountState" => {
                                json!({"operation_id":"account","method":"queryAccountState","status":"completed","result":{}})
                            }
                            "/api/apple/queryState" => {
                                json!({"operation_id":"read","method":"queryState","status":"completed","result":{}})
                            }
                            path => panic!("unexpected route {path}"),
                        };
                        Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                            hyper::body::Bytes::from(value.to_string()),
                        )))
                    }
                });
                let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(socket), handler)
                    .await;
            });
        }
    });
    let mut runtime = FunctionRuntime::new("127.0.0.1".into(), None, true);
    runtime.configure(&crate::AppCapabilities {
        control: true,
        zx_control: Some(endpoint),
        ..Default::default()
    });
    runtime.command(
        FunctionCommand::Invoke {
            id: "store-login".into(),
            text: "test@example.com----secret".into(),
        },
        &|_| {},
    );
    tokio::time::timeout(Duration::from_secs(2), waiting.recv())
        .await
        .unwrap()
        .unwrap();
    runtime.command(
        FunctionCommand::Invoke {
            id: "apple-query".into(),
            text: String::new(),
        },
        &|_| {},
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let event = tokio::time::timeout_at(deadline, runtime.rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let FunctionEvent::ForOperation { id, event } = event {
            if let FunctionEvent::State { record, .. } = *event {
                assert_eq!(id, "apple-query");
                assert_eq!(record["operation_id"], "read");
                break;
            }
        }
    }
    drop(runtime);
    server.abort();
}

#[tokio::test]
async fn cloud_login_resolves_fresh_store_account_before_invoking() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "a".repeat(64),
    )
    .unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(worker(client, rx, events));
    let peer = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TestStream::new(socket);
        socket = reconnect(&listener, socket).await;
        let (_, query) = packet(&mut socket).await;
        assert_eq!(query["method"], "queryAccountState");
        reply(&mut socket, json!({
            "operation_id":"account-read", "method":"queryAccountState", "status":"completed", "result": {
                "app_store":{"status":"signed_in","account":{"apple_id":"fresh@test","authenticated":true}},
                "icloud":{"status":"not_signed_in","account":null},
                "identity":{"status":"signed_in","account":{"apple_id":"unrelated@test"}}
            }
        })).await;
        socket = reconnect(&listener, socket).await;
        let (_, invoke) = packet(&mut socket).await;
        assert_eq!(invoke["method"], "enableICloud");
        assert_eq!(
            invoke["params"],
            json!({
                "apple_id":"fresh@test", "password":"test-password", "device_passcode":"001234"
            })
        );
        reply(
            &mut socket,
            json!({
                "operation_id":"cloud-login", "method":"enableICloud", "status":"completed",
                "result":{"outcome":"succeeded"}
            }),
        )
        .await;
    });
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    // Missing local configuration must not even start a phone mutation.
    commands
        .send(FunctionCommand::Invoke {
            id: "cloud-login".into(),
            text: "test-password".into(),
        })
        .await
        .unwrap();
    assert!(
        matches!(next(&mut states).await, FunctionEvent::Error(error) if error.contains("锁屏密码"))
    );
    commands
        .send(FunctionCommand::Invoke {
            id: "cloud-login".into(),
            text: "密码=test-password\n设备密码=001234".into(),
        })
        .await
        .unwrap();
    loop {
        match next(&mut states).await {
            FunctionEvent::State { record, .. } if record["status"] == "completed" => break,
            FunctionEvent::Error(error) | FunctionEvent::Uncertain(error) => panic!("{error}"),
            _ => {}
        }
    }
    peer.await.unwrap();
    actor.abort();
}

#[tokio::test]
async fn managed_login_without_password_change_authenticates_and_keeps_original_password() {
    let dir = tempfile::tempdir().unwrap();
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    let ctx = apple_accounts::Context::at(paths.clone(), None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new("127.0.0.1", listener.local_addr().unwrap().port(), "test".into()).unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(apple_accounts::run(client, rx, events, ctx));
    assert!(matches!(next(&mut states).await, FunctionEvent::Available(true)));
    let text = apple_credentials::login_text("skip@example.test----Original123", false).unwrap();
    commands.send(FunctionCommand::Invoke { id:"store-login".into(), text }).await.unwrap();
    let mut socket = TestStream::new(listener.accept().await.unwrap().0);
    assert_eq!(packet(&mut socket).await.0,33);
    // Skipping rotation also works when the phone has no password-change capability.
    reply(&mut socket,json!({"ok":true})).await;
    let (_,login) = packet(&mut socket).await;
    assert_eq!(login["method"],"signInAppStore");
    assert!(login["params"].get("auto_change_password").is_none());
    reply(&mut socket,json!({"operation_id":"login-only","method":"signInAppStore","status":"completed","result":{"outcome":"succeeded","authenticated":1}})).await;
    loop {
        match next(&mut states).await {
            FunctionEvent::State{record,..} if record["status"]=="completed"=>break,
            FunctionEvent::Error(error)|FunctionEvent::Uncertain(error)=>panic!("{error}"),
            _=>(),
        }
    }
    let account = rv_core::workspace::WorkspaceStore::open(&paths).unwrap().apple_account("skip@example.test").unwrap().unwrap();
    assert_eq!(account.password,"Original123");
    assert_eq!(account.original_password,"Original123");
    assert!(account.pending_password.is_none());
    assert!(account.password_change_operation_id.is_none());
    assert!(account.password_changed_at.is_none());
    assert_eq!(account.account_status,rv_core::workspace::AppleAccountStatus::Active);
    let mut line=String::new();
    assert_eq!(socket.read_line(&mut line).await.unwrap(),0,"unchecked login must send no password-change request");
    actor.abort();
}

#[tokio::test]
async fn managed_first_login_persists_candidate_before_ios_change_and_reuses_new_password() {
    let dir = tempfile::tempdir().unwrap();
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    let ctx = apple_accounts::Context::at(paths.clone(), Some("device-a".into()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "test".into(),
    )
    .unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(apple_accounts::run(client, rx, events, ctx));
    assert!(matches!(
        next(&mut states).await,
        FunctionEvent::Available(true)
    ));
    commands
        .send(FunctionCommand::InvokeForAccount {
            apple_id: "first@test".into(),
            id: "store-login".into(),
            text: "First@Test----Original123----https://code.example.test/current".into(),
        })
        .await
        .unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = TestStream::new(socket);
    assert_eq!(packet(&mut socket).await.0, 33);
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let (_, login) = packet(&mut socket).await;
    assert_eq!(login["method"], "signInAppStore");
    assert_eq!(login["params"]["password"], "Original123");
    reply(&mut socket,json!({"operation_id":"login-1","method":"signInAppStore","status":"completed","result":{"outcome":"succeeded","authenticated":1}})).await;
    assert_eq!(packet(&mut socket).await.0, 33);
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let (_, change) = packet(&mut socket).await;
    assert_eq!(change["method"], "changePassword");
    assert_eq!(change["params"]["password"], "Original123");
    let password = change["params"]["new_password"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(password.len(), 8);
    // This read is before the simulated iOS mutation responds: durability precedes dispatch.
    let store = rv_core::workspace::WorkspaceStore::open(&paths).unwrap();
    let pending = store.apple_account("first@test").unwrap().unwrap();
    assert_eq!(pending.pending_password.as_deref(), Some(password.as_str()));
    assert_eq!(pending.password, "Original123");
    assert_eq!(pending.original_password, "Original123");
    reply(&mut socket,json!({"operation_id":"password-1","method":"changePassword","status":"completed","result":{"outcome":"succeeded","password_changed":1}})).await;
    assert_eq!(packet(&mut socket).await.0, 33);
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let (_, confirm) = packet(&mut socket).await;
    assert_eq!(confirm["method"], "signInAppStore");
    assert_eq!(confirm["params"]["password"], password);
    reply(&mut socket,json!({"operation_id":"login-2","method":"signInAppStore","status":"completed","result":{"outcome":"succeeded","authenticated":1}})).await;
    loop {
        if let FunctionEvent::State { record, .. } = next(&mut states).await {
            if record["status"] == "completed" {
                assert_eq!(record["method"], "signInAppStore");
                assert_eq!(record["result"]["outcome"], "succeeded");
                break;
            }
        }
    }
    let saved = store.apple_account("first@test").unwrap().unwrap();
    assert_eq!(saved.password, password);
    assert_eq!(saved.original_password, "Original123");
    assert!(saved.pending_password.is_none());
    assert_eq!(
        saved.init_status,
        rv_core::workspace::AppleInitStatus::Ready
    );
    assert_eq!(saved.device_id.as_deref(), Some("device-a"));
    assert!(saved.first_login_at.is_some() && saved.password_changed_at.is_some());
    // Reusing the same pasted original must not overwrite the confirmed password or rotate again.
    commands
        .send(FunctionCommand::Invoke {
            id: "store-login".into(),
            text: "FIRST@test----Original123".into(),
        })
        .await
        .unwrap();
    assert_eq!(packet(&mut socket).await.0, 33);
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let (_, again) = packet(&mut socket).await;
    assert_eq!(again["params"]["password"], password);
    assert_eq!(again["method"], "signInAppStore");
    reply(&mut socket,json!({"operation_id":"login-3","method":"signInAppStore","status":"completed","result":{"outcome":"succeeded","authenticated":true}})).await;
    loop {
        if let FunctionEvent::State { record, .. } = next(&mut states).await {
            if record["status"] == "completed" {
                break;
            }
        }
    }
    assert_eq!(
        store
            .apple_account("first@test")
            .unwrap()
            .unwrap()
            .original_password,
        "Original123"
    );
    drop(commands);
    actor.await.unwrap();
}

#[tokio::test]
async fn managed_unknown_password_change_preserves_both_passwords_and_does_not_retry() {
    let dir = tempfile::tempdir().unwrap();
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    let ctx = apple_accounts::Context::at(paths.clone(), None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "test".into(),
    )
    .unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(apple_accounts::run(client, rx, events, ctx));
    let _ = next(&mut states).await;
    commands
        .send(FunctionCommand::Invoke {
            id: "store-login".into(),
            text: "unknown@test----Original123".into(),
        })
        .await
        .unwrap();
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = TestStream::new(socket);
    let _ = packet(&mut socket).await;
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let _ = packet(&mut socket).await;
    reply(&mut socket,json!({"operation_id":"initial","method":"signInAppStore","status":"completed","result":{"outcome":"succeeded","authenticated":true}})).await;
    let _ = packet(&mut socket).await;
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let (_, change) = packet(&mut socket).await;
    let candidate = change["params"]["new_password"]
        .as_str()
        .unwrap()
        .to_owned();
    reply(&mut socket,json!({"operation_id":"password-unknown","method":"changePassword","status":"completed","error":{"domain":"org.trollvnc.apple","code":6},"result":{"outcome":"unknown"}})).await;
    loop {
        if let FunctionEvent::State { record, .. } = next(&mut states).await {
            if record["status"] == "completed" {
                break;
            }
        }
    }
    let store = rv_core::workspace::WorkspaceStore::open(&paths).unwrap();
    let account = store.apple_account("unknown@test").unwrap().unwrap();
    assert_eq!(account.password, "Original123");
    assert_eq!(
        account.pending_password.as_deref(),
        Some(candidate.as_str())
    );
    assert_eq!(
        account.init_status,
        rv_core::workspace::AppleInitStatus::Unknown
    );
    assert_eq!(
        account.password_change_operation_id.as_deref(),
        Some("password-unknown")
    );
    commands
        .send(FunctionCommand::Invoke {
            id: "store-login".into(),
            text: "unknown@test----Original123".into(),
        })
        .await
        .unwrap();
    loop {
        if matches!(next(&mut states).await, FunctionEvent::Error(_)) {
            break;
        }
    }
    let mut no_request = String::new();
    socket.read_line(&mut no_request).await.unwrap();
    // Recover the original operation; never issue another password mutation.
    commands
        .send(FunctionCommand::Resume {
            task: 31,
            operation_id: "password-unknown".into(),
        })
        .await
        .unwrap();
    let _ = packet(&mut socket).await;
    reply(&mut socket, json!({"ok":true,"apple_password_change":1})).await;
    let (_, query) = packet(&mut socket).await;
    assert_eq!(query["action"], "result");
    assert_eq!(query["operation_id"], "password-unknown");
    reply(&mut socket,json!({"operation_id":"password-unknown","method":"changePassword","status":"completed","error":{"domain":"org.trollvnc.apple","code":11,"reason":"account_locked"},"result":{"outcome":"failed","password_changed":true}})).await;
    loop {
        if let FunctionEvent::State { record, .. } = next(&mut states).await {
            if record["status"] == "completed" {
                break;
            }
        }
    }
    let recovered = store.apple_account("unknown@test").unwrap().unwrap();
    assert_eq!(recovered.password, candidate);
    assert_eq!(recovered.original_password, "Original123");
    assert!(recovered.pending_password.is_none());
    assert_eq!(
        recovered.account_status,
        rv_core::workspace::AppleAccountStatus::Locked
    );
    drop(commands);
    actor.await.unwrap();
}

#[tokio::test]
async fn managed_manual_change_preserves_ready_and_does_not_switch_other_media_account() {
    let dir = tempfile::tempdir().unwrap();
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    let mut store = rv_core::workspace::WorkspaceStore::open(&paths).unwrap();
    let a = store
        .prepare_apple_login("identity@test", "Original123", None, None, &json!({}))
        .unwrap()
        .account;
    let a = store.apple_login_succeeded(&a).unwrap();
    let a = store.begin_apple_password_change(&a).unwrap();
    let ready = store.apple_password_change_succeeded(&a).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "test".into(),
    )
    .unwrap();
    let (commands, rx) = mpsc::channel(8);
    let (events, mut states) = mpsc::channel(32);
    let actor = tokio::spawn(apple_accounts::run(
        client,
        rx,
        events,
        apple_accounts::Context::at(paths.clone(), None),
    ));
    let _ = next(&mut states).await;
    let mut connection = None;
    for succeed in [false, true] {
        commands
            .send(FunctionCommand::InvokeForAccount {
                id: "apple-password-change".into(),
                text: String::new(),
                apple_id: "identity@test".into(),
            })
            .await
            .unwrap();
        // The first request uses the shared HTTP/2 transport for the read-only preflight.
        if connection.is_none() {
            let (stream, _) = listener.accept().await.unwrap();
            connection = Some(TestStream::new(stream));
        }
        let socket = connection.as_mut().unwrap();
        assert_eq!(packet(socket).await.0, 33);
        reply(socket, json!({"ok":true,"apple_password_change":1})).await;
        let (_, query) = packet(socket).await;
        assert_eq!(query["method"], "queryAccountState");
        reply(socket,json!({"operation_id":"state","method":"queryAccountState","status":"completed","result":{
            "icloud":{"status":"not_signed_in","account":null},
            "identity":{"status":"signed_in","account":{"apple_id":"identity@test"}},
            "app_store":{"status":"signed_in","account":{"apple_id":"other-media@test","authenticated":true}}
        }})).await;
        assert_eq!(packet(socket).await.0, 33);
        reply(socket, json!({"ok":true,"apple_password_change":1})).await;
        let (_, change) = packet(socket).await;
        assert_eq!(change["method"], "changePassword");
        assert_eq!(change["params"]["apple_id"], "identity@test");
        assert_eq!(change["params"]["password"], ready.password);
        let candidate = change["params"]["new_password"]
            .as_str()
            .unwrap()
            .to_owned();
        let saved = store.apple_account("identity@test").unwrap().unwrap();
        assert_eq!(saved.pending_password.as_deref(), Some(candidate.as_str()));
        let result = if succeed {
            json!({"operation_id":"manual","method":"changePassword","status":"completed","result":{"outcome":"succeeded","password_changed":true}})
        } else {
            json!({"operation_id":"manual","method":"changePassword","status":"completed","error":{"domain":"org.trollvnc.apple","code":3},"result":{"outcome":"failed"}})
        };
        reply(socket, result).await;
        loop {
            if let FunctionEvent::State { record, .. } = next(&mut states).await {
                if record["status"] == "completed" {
                    assert_eq!(record["method"], "changePassword");
                    break;
                }
            }
        }
        let saved = store.apple_account("identity@test").unwrap().unwrap();
        assert_eq!(
            saved.init_status,
            rv_core::workspace::AppleInitStatus::Ready
        );
        assert!(saved.pending_password.is_none());
        assert_eq!(saved.original_password, "Original123");
        assert_eq!(
            saved.password,
            if succeed {
                candidate
            } else {
                ready.password.clone()
            }
        );
        // No Store login is requested before or after changing the identity password.
        assert!(
            tokio::time::timeout(Duration::from_millis(75), packet(socket))
                .await
                .is_err()
        );
    }
    drop(commands);
    actor.await.unwrap();
}

#[test]
fn app_state_stable_errors_preserve_legacy_codes_and_known_partial_failures() {
    assert!(uncertain_result(
        32,
        &json!({"error":{"code":5,"error_code":"operation_failed","outcome_unknown":true}})
    ));
    assert!(uncertain_result(
        32,
        &json!({"error":{"code":5,"error_code":"outcome_unknown"}})
    ));
    assert!(!uncertain_result(
        32,
        &json!({"error":{"code":5,"error_code":"restore_failed","state_may_be_partial":true}})
    ));
    assert!(!uncertain_result(
        31,
        &json!({"error":{"code":5,"error_code":"outcome_unknown"}})
    ));
    let failure =
        json!({"error":{"code":5,"error_code":"snapshot_busy","message":"Snapshot is busy"}});
    assert_eq!(service_error_code(&failure), Some("snapshot_busy"));
    assert_eq!(service_error(&failure), "原生请求失败：Snapshot is busy");
    assert_eq!(
        service_error_message(&json!({"error":"legacy raw error"})),
        "legacy raw error"
    );
    assert_eq!(
        service_error_message(&json!({"error":{"reason":"legacy_reason"}})),
        "legacy_reason"
    );
    assert_eq!(
        service_error_code(&json!({"error":{"error_code":"bad/code","code":"legacy_code"}})),
        Some("legacy_code")
    );
    assert_eq!(
        service_error_message(
            &json!({"error":{"message":"bad\nlog", "error_code":"snapshot_busy"}})
        ),
        "snapshot_busy"
    );
    assert_eq!(
        service_error_message(
            &json!({"error":{"message":"x".repeat(1025), "error_code":"snapshot_busy"}})
        ),
        "snapshot_busy"
    );
    assert_eq!(
        service_error_message(&json!({"error":{"error_code":"bad/code"}})),
        "unknown"
    );
}

#[tokio::test]
async fn card_delete_uses_authenticated_shadow_api_without_replay() {
    tokio::time::timeout(Duration::from_secs(12), async {
        for unknown in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = crate::phone_http::PhoneHttpClient::new("127.0.0.1", listener.local_addr().unwrap().port(), "test".into()).unwrap();
            let (commands, rx) = mpsc::channel(8);
            let (events, mut states) = mpsc::channel(8);
            let actor = tokio::spawn(worker(client, rx, events));
            assert!(matches!(next(&mut states).await, FunctionEvent::Available(true)));
            let backup = "snapshot:C9EB7804-2062-4519-AC8D-6F68972574F3";
            commands.send(FunctionCommand::Invoke { id:"app-delete".into(), text:format!("App=lt.manodrabuziai.fr\n备份={backup}") }).await.unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = TestStream::new(socket);
            assert_eq!(packet(&mut socket).await.0, 33);
            reply(&mut socket, json!({"ok":true})).await;
            let (task, request) = packet(&mut socket).await;
            assert_eq!(task, 32);
            assert_eq!(request, json!({"action":"invoke", "method":"delete", "params":{"bundle_id":"lt.manodrabuziai.fr", "backup_id":backup, "requester":"rv"}}));
            let mut response = json!({"operation_id":"delete-card", "method":"delete", "status":"completed", "result":{"bundle_id":"lt.manodrabuziai.fr", "backup_id":backup, "idfv":"C9EB7804-2062-4519-AC8D-6F68972574F3", "deleted":true}});
            if unknown {
                response["error"] = json!({"domain":"TVAppStateServices", "code":4, "outcome_unknown":true});
                response["result"]["outcome"] = json!("unknown");
            }
            reply(&mut socket, response).await;
            loop {
                match next(&mut states).await {
                    FunctionEvent::State { task:32, record } if record["status"] == "completed" => {
                        assert_eq!(uncertain_result(32, &record), unknown);
                        break;
                    }
                    FunctionEvent::Error(error) => panic!("delete request failed: {error}"),
                    _ => {}
                }
            }
            assert!(tokio::time::timeout(Duration::from_millis(250), socket.packets.recv()).await.is_err(), "delete must not be replayed");
            actor.abort();
        }
    }).await.unwrap();
}

#[tokio::test]
async fn card_delete_attempt_scope_is_retired_without_affecting_retry() {
    let mut runtime = FunctionRuntime::new("127.0.0.1".into(), None, true);
    let (first, mut first_rx) = mpsc::channel(1);
    let (second, mut second_rx) = mpsc::channel(1);
    runtime.workers.insert("card-delete-first".into(), first);
    runtime.workers.insert("card-delete-retry".into(), second);
    runtime
        .routes
        .insert("native-first".into(), "card-delete-first".into());
    runtime
        .routes
        .insert("native-retry".into(), "card-delete-retry".into());
    runtime.events.send(FunctionEvent::ForOperation {
        id:"card-delete-first".into(), event:Box::new(FunctionEvent::State {task:32,
            record:json!({"operation_id":"native-first", "method":"delete", "status":"completed", "result":{}})})
    }).await.unwrap();
    let received = std::cell::RefCell::new(Vec::new());
    runtime.advance(&|event| received.borrow_mut().push(event));
    assert!(
        matches!(&received.borrow()[0], FunctionEvent::ForOperation {id,..} if id=="card-delete-first")
    );
    assert!(first_rx.recv().await.is_none());
    assert!(runtime.workers.contains_key("card-delete-retry"));
    assert!(!runtime.routes.contains_key("native-first"));
    assert_eq!(runtime.routes["native-retry"], "card-delete-retry");
    assert!(
        tokio::time::timeout(Duration::from_millis(25), second_rx.recv())
            .await
            .is_err()
    );
}

#[test]
fn backup_delete_requires_a_confirmed_matching_identity_receipt() {
    let bundle = "lt.manodrabuziai.fr";
    let idfv = "C9EB7804-2062-4519-AC8D-6F68972574F3";
    let backup = format!("snapshot:{idfv}");
    let complete = json!({"operation_id":"delete-card","status":"completed","method":"delete",
        "result":{"deleted":true,"bundle_id":bundle,"idfv":idfv,"backup_id":backup}});
    assert!(confirmed_backup_deletion(&complete, bundle, &backup));
    for field in ["deleted", "bundle_id", "idfv", "backup_id"] {
        let mut missing = complete.clone();
        missing["result"].as_object_mut().unwrap().remove(field);
        assert!(
            !confirmed_backup_deletion(&missing, bundle, &backup),
            "missing {field}"
        );
        let mut mismatched = complete.clone();
        mismatched["result"][field] = json!("wrong");
        assert!(
            !confirmed_backup_deletion(&mismatched, bundle, &backup),
            "wrong {field}"
        );
    }
    for outcome in ["failed", "partial", "unknown"] {
        let mut failed = complete.clone();
        failed["result"]["outcome"] = json!(outcome);
        assert!(!confirmed_backup_deletion(&failed, bundle, &backup));
    }
    let mut failed = complete.clone();
    failed["error"] = json!({"message":"failed"});
    assert!(!confirmed_backup_deletion(&failed, bundle, &backup));
    let mut running = complete.clone();
    running["status"] = json!("running");
    assert!(!confirmed_backup_deletion(&running, bundle, &backup));
    let mut wrong_method = complete;
    wrong_method["method"] = json!("restore");
    assert!(!confirmed_backup_deletion(&wrong_method, bundle, &backup));
}

#[tokio::test]
async fn backup_overview_wire_uses_only_the_summary_route_and_bundle() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = crate::phone_http::PhoneHttpClient::new(
        "127.0.0.1",
        listener.local_addr().unwrap().port(),
        "fixture".into(),
    )
    .unwrap();
    let spec = spec::operation("app-backup-overview").unwrap();
    let params = parse_operation(spec, "App=test.app").unwrap().params;
    let request = tokio::spawn(async move {
        let mut wire = Wire {
            client,
            app_state_stream: false,
            apple_password_change: false,
        };
        let result = wire
            .request(
                32,
                json!({"action":"invoke","method":spec.method,"params":params}),
            )
            .await;
        (wire, result)
    });
    let (socket, _) = listener.accept().await.unwrap();
    let mut socket = TestStream::new(socket);
    let (task, body) = packet(&mut socket).await;
    assert_eq!(task, 32);
    assert_eq!(
        body,
        json!({"action":"invoke","method":"backup-overview","params":{"bundle_id":"test.app"}})
    );
    let result = json!({"format":"ShadowBackupOverview1","bundle_id":"test.app","backup_count":0,"phone_count":0,"rv_count":0,"total_size_bytes":0,"latest_backup_at":null});
    reply(&mut socket,json!({"operation_id":"overview-op","method":"backup-overview","status":"completed","result":result})).await;
    let (mut wire, received) = request.await.unwrap();
    assert_eq!(received.unwrap()["result"], result);
    assert!(
        wire.request(
            32,
            json!({"action":"invoke","method":"not-an-allowed-route","params":{}})
        )
        .await
        .is_err()
    );
    socket.read_line(&mut String::new()).await.unwrap();
}
