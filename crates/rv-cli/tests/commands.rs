use serde_json::{Value, json};
use std::process::Command;
fn invoke(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_rv-cli"))
        .args(args)
        .output()
        .unwrap();
    let value = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("stdout must be one JSON object"));
    (output.status.code().unwrap(), value)
}
#[test]
fn binary_discovery_and_failures_have_stable_machine_contracts() {
    let (code, schema) = invoke(&["schema", "offers.counter"]);
    assert_eq!(code, 0);
    assert_eq!(schema["data"]["arguments"]["amount"]["type"], "string");
    assert_eq!(schema["data"]["arguments"]["request-id"]["required"], true);
    let (code, schema) = invoke(&["schema", "shops.list"]);
    assert_eq!(code, 0);
    assert_eq!(
        schema["data"]["arguments"]["has-products"]["type"],
        "boolean"
    );
    let (code, batch) = invoke(&["schema", "offers.list"]);
    assert_eq!(code, 0);
    for flag in ["all-shops", "refresh", "has-products"] {
        assert_eq!(batch["data"]["arguments"][flag]["type"], "boolean");
    }
    assert_eq!(batch["data"]["output"]["contract_version"], 2);
    let (code, error) = invoke(&["messages", "changes", "--shop", "bad", "--chat", "chat"]);
    assert_eq!(code, 2);
    assert_eq!(error["ok"], false);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing");
    let (code, error) = invoke(&["shops", "list", "--data-dir", path.to_str().unwrap()]);
    assert_eq!(code, 8);
    assert_eq!(error["error"]["code"], "workspace_unavailable");
    assert!(!path.exists());
}
#[test]
fn binary_lists_existing_workspace_without_exposing_notes_or_credentials() {
    use rv_core::{
        AddressBook, Connection, StorePaths,
        workspace::{AppAuth, AppId, WorkspaceStore},
    };
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = AddressBook::load(paths.clone()).unwrap();
    let phone = Connection::new("test", "127.0.0.1", 5900);
    book.upsert(phone.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    store.sync_backups(phone.id,"lt.manodrabuziai.fr",&json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","idfv":id.as_str(),"backup_id":"snapshot:test"}]})).unwrap();
    store
        .save_auth(
            &id,
            &AppAuth {
                access_token: "not-for-agent-output".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut app = store.load(&id).unwrap();
    app.note = "private backup content".into();
    app.metadata = json!({"login":"test-shop"}).to_string();
    store.save(&app).unwrap();
    let (code, result) = invoke(&[
        "shops",
        "list",
        "--data-dir",
        dir.path().to_str().unwrap(),
        "--select",
        "id,name",
    ]);
    assert_eq!(code, 0);
    assert_eq!(result["data"][0]["name"], "test-shop");
    assert_eq!(result["data"][0]["id"], id.as_str());
    assert!(!result.to_string().contains("not-for-agent-output"));
    assert!(!result.to_string().contains("private backup content"));
    let (code, result) = invoke(&[
        "shops",
        "list",
        "--has-products",
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert!(result["data"].as_array().unwrap().is_empty());
    let (code, batch) = invoke(&[
        "offers",
        "list",
        "--all-shops",
        "--status",
        "pending",
        "--data-dir",
        dir.path().to_str().unwrap(),
    ]);
    assert_eq!(code, 0);
    assert_eq!(batch, json!({"ok":true,"data":[]}));
}

#[test]
fn two_cli_processes_share_one_send_intent_and_keep_human_draft() {
    use rv_core::{
        AddressBook, Connection, StorePaths,
        workspace::{AppAuth, AppId, WorkspaceStore},
    };
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = AddressBook::load(paths.clone()).unwrap();
    let phone = Connection::new("test", "127.0.0.1", 5900);
    book.upsert(phone.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    store.sync_backups(phone.id,"lt.manodrabuziai.fr",&json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","idfv":id.as_str(),"backup_id":"snapshot:test"}]})).unwrap();
    store
        .save_auth(
            &id,
            &AppAuth {
                access_token: "fixture".into(),
                ..Default::default()
            },
        )
        .unwrap();
    rv_business::agent::query(&paths, "shops.list", None, None, None, &Default::default()).unwrap();
    let c = rv_business::chat::Conversation {
        id: "test-chat".into(),
        app_id: id.clone(),
        remote_id: "01a0d934-4000-7cdd-b5ab-a42ed00a00dc".into(),
        title: "Buyer".into(),
        account: "Shop".into(),
        bundle: "lt.manodrabuziai.fr".into(),
        avatar: None,
        preview: String::new(),
        updated_at: 0,
        unread: true,
        allow_reply: Some(true),
        kind: "private".into(),
        items: vec![],
        payload: json!({}),
    };
    let raw = serde_json::to_string(&c).unwrap();
    store.business_transaction(|db| {
        db.execute("INSERT INTO chat_conversations(id,app_id,remote_id,title,preview,updated_at,unread,allow_reply,data) VALUES('test-chat',?1,?2,'Buyer','',0,1,1,?3)",[id.as_str(),c.remote_id.as_str(),raw.as_str()])?;
        db.execute("INSERT INTO chat_drafts VALUES('test-chat','human draft')",[])?;Ok(())
    }).unwrap();
    let spawn = || {
        Command::new(env!("CARGO_BIN_EXE_rv-cli"))
            .args([
                "messages",
                "send",
                "--shop",
                id.as_str(),
                "--chat",
                "test-chat",
                "--request-id",
                "one-intent",
                "--text",
                "reply",
                "--data-dir",
                dir.path().to_str().unwrap(),
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = spawn();
    let b = spawn();
    let a = a.wait_with_output().unwrap();
    let b = b.wait_with_output().unwrap();
    assert!(a.status.success());
    assert!(b.status.success());
    let a: Value = serde_json::from_slice(&a.stdout).unwrap();
    let b: Value = serde_json::from_slice(&b.stdout).unwrap();
    assert_eq!(a["data"]["id"], b["data"]["id"]);
    let count: i64 = store
        .business_read(|db| {
            db.query_row("SELECT count(*) FROM chat_outbox", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(
        rv_business::chat::draft(&paths, "test-chat").unwrap(),
        "human draft"
    );
}
