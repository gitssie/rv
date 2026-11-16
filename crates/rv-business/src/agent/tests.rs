use super::*;
use rusqlite::params;
use rv_core::{AddressBook, Connection, workspace::AppAuth};
fn fixture() -> (tempfile::TempDir, StorePaths, WorkspaceStore, AppId, String) {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = AddressBook::load(paths.clone()).unwrap();
    let phone = Connection::new("fixture", "127.0.0.1", 5900);
    book.upsert(phone.clone());
    book.save().unwrap();
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    store.sync_backups(phone.id,"lt.manodrabuziai.fr",&json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","idfv":id.as_str(),"backup_id":"snapshot:fixture"}]})).unwrap();
    store
        .save_auth(
            &id,
            &AppAuth {
                access_token: "never-return-token".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut app = store.load(&id).unwrap();
    app.metadata = json!({"user_id":123,"login":"fixture"}).to_string();
    store.save(&app).unwrap();
    persist(&mut store, &id, &detail(1, "hello"));
    let chat = store
        .business_read(|db| {
            db.query_row("SELECT id FROM chat_conversations", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    (dir, paths, store, id, chat)
}
fn detail(n: u64, body: &str) -> Value {
    json!({"id":"01a0d934-4000-7cdd-b5ab-a42ed00a00dc","conversation_type":"private","allow_reply":true,"is_unread_by_current_user":true,"data":{"current_user_side":"seller","transaction_id":"1001","inventory_items":[]},
        "opposite_users":[{"type":"user","data":{"id":"456","login":"Emma"}}],"messages":[{"id":format!("wrapper-{n}"),"sender_id":"456","conversation_id":"01a0d934-4000-7cdd-b5ab-a42ed00a00dc","created_at":"2026-10-13T10:01:00Z","message_type":"legacy_reply","data":{"entity":{"id":n,"body":body,"access_token":"must-not-leak"}}}],"pagination":{"has_next":false}})
}
fn persist(store: &mut WorkspaceStore, id: &AppId, reply: &Value) {
    let plugin = crate::chat::strategy("lt.manodrabuziai.fr").unwrap();
    let batch = plugin
        .parse_detail(
            &store.load(id).unwrap(),
            "01a0d934-4000-7cdd-b5ab-a42ed00a00dc",
            reply,
        )
        .unwrap();
    store
        .business_transaction(|db| crate::chat::tool_persist(db, id, &batch))
        .unwrap();
}
fn list(paths: &StorePaths, id: &AppId, chat: &str) -> Value {
    query(
        paths,
        "messages.list",
        Some(id.as_str()),
        Some(chat),
        None,
        &ListOptions::default(),
    )
    .unwrap()
}
#[test]
fn bounded_projection_has_no_raw_payload_and_does_not_mark_read() {
    let (_dir, paths, mut store, id, chat) = fixture();
    persist(&mut store, &id, &detail(1, &"字".repeat(400)));
    let output = list(&paths, &id, &chat);
    assert_eq!(
        output["data"][0]["body"].as_str().unwrap().chars().count(),
        280
    );
    assert_eq!(output["data"][0]["body_truncated"], true);
    assert!(!output.to_string().contains("must-not-leak"));
    assert!(!output.to_string().contains("never-return-token"));
    let count: i64 = store
        .business_read(|db| {
            db.query_row("SELECT COUNT(*) FROM chat_read_requests", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(count, 0);
    let unread: bool = store
        .business_read(|db| {
            db.query_row(
                "SELECT unread FROM chat_conversations WHERE id=?1",
                [&chat],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert!(unread);
    assert_eq!(
        query(
            &paths,
            "messages.list",
            Some(id.as_str()),
            Some(&chat),
            None,
            &ListOptions {
                select: Some("invalid".into()),
                ..Default::default()
            }
        )
        .unwrap_err()
        .exit,
        2
    );
}
#[test]
fn incremental_snapshot_deduplicates_wrappers_and_never_skips_concurrent_pages() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let checkpoint = list(&paths, &id, &chat)["meta"]["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut same = detail(1, "hello");
    same["messages"][0]["id"] = json!("regenerated");
    persist(&mut store, &id, &same);
    let mut options = ListOptions {
        since: Some(checkpoint.clone()),
        limit: 1,
        ..Default::default()
    };
    let empty = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &options,
    )
    .unwrap();
    assert_eq!(empty["data"], json!([]));
    persist(&mut store, &id, &detail(2, "second"));
    persist(&mut store, &id, &detail(3, "third"));
    let first = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &options,
    )
    .unwrap();
    assert_eq!(first["meta"]["has_more"], true);
    assert!(first["meta"]["checkpoint"].is_null());
    persist(&mut store, &id, &detail(4, "fourth"));
    options.since = None;
    options.cursor = Some(first["meta"]["next_cursor"].as_str().unwrap().into());
    let second = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &options,
    )
    .unwrap();
    assert_eq!(second["data"][0]["body"], "third");
    options.cursor = None;
    options.since = Some(second["meta"]["checkpoint"].as_str().unwrap().into());
    let last = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &options,
    )
    .unwrap();
    assert_eq!(last["data"][0]["body"], "fourth");
    let replay = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &options,
    )
    .unwrap();
    assert_eq!(last, replay);
    let mut changed = detail(1, "edited");
    changed["messages"][0]["created_at"] = json!("2026-10-12T10:01:00Z");
    persist(&mut store, &id, &changed);
    options.since = Some(last["meta"]["checkpoint"].as_str().unwrap().into());
    assert_eq!(
        query(
            &paths,
            "messages.changes",
            Some(id.as_str()),
            Some(&chat),
            None,
            &options
        )
        .unwrap()["data"][0]["body"],
        "edited"
    );
    options.since = Some("不是游标".into());
    assert_eq!(
        query(
            &paths,
            "messages.changes",
            Some(id.as_str()),
            Some(&chat),
            None,
            &options
        )
        .unwrap_err()
        .exit,
        2
    );
}
#[test]
fn offer_status_updates_are_changes_without_duplicate_messages() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let mut quote = detail(9, "unused");
    quote["messages"][0]["message_type"] = json!("legacy_offer_request");
    quote["messages"][0]["data"] = json!({"id":9,"entity":{"offer_request_id":9,"transaction_id":1001,"current":true,"status":10,"price":{"amount":"25.00","currency_code":"EUR"}}});
    persist(&mut store, &id, &quote);
    let checkpoint = list(&paths, &id, &chat)["meta"]["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    quote["messages"][0]["data"]["entity"]["status"] = json!(20);
    persist(&mut store, &id, &quote);
    let output = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(output["data"].as_array().unwrap().len(), 1);
    assert_eq!(output["data"][0]["offer"]["state"], "accepted");
    assert_eq!(output["data"][0]["offer"]["actions"], json!([]));
}
#[tokio::test]
async fn send_idempotency_preserves_draft_and_survives_confirmed_outbox_deletion() {
    let (_dir, paths, mut store, id, chat) = fixture();
    crate::chat::save_draft(&paths, &chat, "human draft").unwrap();
    let send = || WriteInput {
        command: "messages.send",
        shop: id.as_str(),
        chat: &chat,
        message: None,
        text: Some("reply"),
        amount: None,
        currency: None,
        request_id: "one-intent",
    };
    // No proxy: the intent is queued but no real network request can be made.
    let (a, b) = tokio::join!(mutate(&paths, send()), mutate(&paths, send()));
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a["data"]["id"], b["data"]["id"]);
    assert_eq!(crate::chat::draft(&paths, &chat).unwrap(), "human draft");
    let count: i64 = store
        .business_read(|db| {
            db.query_row("SELECT count(*) FROM chat_outbox", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(count, 1);
    let mut conflicting = send();
    conflicting.text = Some("different");
    assert_eq!(mutate(&paths, conflicting).await.unwrap_err().exit, 5);
    let key = a["data"]["id"].as_str().unwrap();
    store
        .business_transaction(|db| {
            db.execute(
                "UPDATE chat_outbox SET remote_id='reply:7',status='submitted' WHERE id=?1",
                [key],
            )?;
            Ok(())
        })
        .unwrap();
    let mut sent = detail(7, "reply");
    sent["messages"][0]["sender_id"] = json!("123");
    persist(&mut store, &id, &sent);
    assert_eq!(
        operation(&paths, id.as_str(), key).unwrap()["data"]["state"],
        "confirmed"
    );
    assert_eq!(
        mutate(&paths, send()).await.unwrap()["data"]["state"],
        "confirmed"
    );
    let count: i64 = store
        .business_read(|db| {
            db.query_row("SELECT count(*) FROM chat_outbox", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(count, 0);
    let raw: String = store
        .business_read(|db| {
            db.query_row(
                "SELECT body FROM chat_drafts WHERE conversation_id=?1",
                params![chat],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(raw, "human draft");
}
#[tokio::test]
async fn process_locks_serialize_same_shop_without_blocking_refresh_lane() {
    let (_dir, paths, _store, id, _chat) = fixture();
    let guard = crate::executor::process_lock(&paths, &id, "business")
        .await
        .unwrap();
    let refresh = crate::executor::process_lock(&paths, &id, "refresh")
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(75),
            crate::executor::process_lock(&paths, &id, "business")
        )
        .await
        .is_err()
    );
    drop(guard);
    drop(refresh);
    assert!(
        crate::executor::process_lock(&paths, &id, "business")
            .await
            .is_ok()
    );
}

#[test]
fn receipt_rekey_keeps_incremental_identity_and_old_tool_reference() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let pending = crate::chat::queue_message(&paths, &id, &chat, "sent").unwrap();
    store
        .business_transaction(|db| {
            db.execute(
                "UPDATE chat_outbox SET status='sending' WHERE id=?1",
                [&pending],
            )?;
            Ok(())
        })
        .unwrap();
    let mut sent = detail(7, "sent");
    sent["messages"][0]["sender_id"] = json!("123");
    persist(&mut store, &id, &sent);
    let snapshot = list(&paths, &id, &chat);
    let old = snapshot["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["body"] == "sent")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let checkpoint = snapshot["meta"]["checkpoint"].as_str().unwrap().to_owned();
    store
        .business_transaction(|db| {
            crate::chat::tool_finish_send(db, &pending, "submitted", Some("reply:7"))
        })
        .unwrap();
    persist(&mut store, &id, &sent);
    let changes = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(changes["data"], json!([]));
    assert_eq!(
        query(
            &paths,
            "messages.get",
            Some(id.as_str()),
            Some(&chat),
            Some(&old),
            &ListOptions::default()
        )
        .unwrap()["data"]["id"],
        pending
    );
}

#[test]
fn inbox_permission_change_is_visible_in_offer_delta() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let mut quote = detail(9, "unused");
    quote["messages"][0]["message_type"] = json!("legacy_offer_request");
    quote["messages"][0]["data"] = json!({"id":9,"entity":{"offer_request_id":9,"transaction_id":1001,"current":true,"status":10,"price":{"amount":"25.00","currency_code":"EUR"}}});
    persist(&mut store, &id, &quote);
    let checkpoint = list(&paths, &id, &chat)["meta"]["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    let plugin = crate::chat::strategy("lt.manodrabuziai.fr").unwrap();
    let mut batch = plugin
        .parse_detail(
            &store.load(&id).unwrap(),
            "01a0d934-4000-7cdd-b5ab-a42ed00a00dc",
            &quote,
        )
        .unwrap();
    batch.conversation.allow_reply = Some(false);
    store
        .business_transaction(|db| {
            crate::chat::tool_persist_conversations(db, &id, &[batch.conversation], false)
        })
        .unwrap();
    let output = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(output["data"].as_array().unwrap().len(), 1);
    assert_eq!(output["data"][0]["offer"]["actions"], json!([]));
}

#[test]
fn database_clone_and_regressed_delta_boundary_reject_old_cursors() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let checkpoint = list(&paths, &id, &chat)["meta"]["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = tempfile::tempdir().unwrap();
    let clone = StorePaths::in_dir(other.path().into());
    // SQLite backup through VACUUM INTO includes WAL state in the clone.
    rusqlite::Connection::open(&paths.database)
        .unwrap()
        .execute("VACUUM INTO ?1", [clone.database.to_str().unwrap()])
        .unwrap();
    assert!(
        query(
            &clone,
            "messages.list",
            Some(id.as_str()),
            Some(&chat),
            None,
            &ListOptions::default()
        )
        .is_ok()
    );
    let result = query(
        &clone,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint.clone()),
            ..Default::default()
        },
    );
    assert!(result.is_err());
    persist(&mut store, &id, &detail(2, "two"));
    persist(&mut store, &id, &detail(3, "three"));
    let first = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint),
            limit: 1,
            ..Default::default()
        },
    )
    .unwrap();
    store.business_transaction(|db|{db.execute("DELETE FROM agent_message_changes WHERE seq=(SELECT MAX(seq) FROM agent_message_changes)",[])?;Ok(())}).unwrap();
    assert!(
        query(
            &paths,
            "messages.changes",
            Some(id.as_str()),
            Some(&chat),
            None,
            &ListOptions {
                cursor: Some(first["meta"]["next_cursor"].as_str().unwrap().into()),
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn uncertain_refresh_reservation_survives_a_new_store_handle() {
    let (_dir, paths, store, id, _chat) = fixture();
    let auth = store.auth(&id).unwrap().unwrap();
    crate::auth_gate::reserve_refresh(&paths, &id, &auth).unwrap();
    assert!(
        crate::auth_gate::reserve_refresh(&StorePaths::in_dir(paths.root.clone()), &id, &auth)
            .is_err()
    );
    crate::auth_gate::finish_refresh(&paths, &id, &auth).unwrap();
    assert!(crate::auth_gate::reserve_refresh(&paths, &id, &auth).is_ok());
}

#[test]
fn definitely_failed_offer_stays_failed_after_later_external_acceptance() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let mut quote = detail(9, "unused");
    quote["messages"][0]["message_type"] = json!("legacy_offer_request");
    quote["messages"][0]["data"] = json!({"id":9,"entity":{"offer_request_id":9,"transaction_id":1001,"current":true,"status":10,"price":{"amount":"25.00","currency_code":"EUR"}}});
    persist(&mut store, &id, &quote);
    let message = query(
        &paths,
        "offers.list",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions::default(),
    )
    .unwrap()["data"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    store.business_transaction(|db| {
        db.execute("INSERT INTO agent_operations(id,app_id,request_id,command,args,chat_id,message_id,state,created_at) VALUES('failed-offer',?1,'failed-key','offers.accept','{}',?2,?3,'failed',0)",params![id.as_str(),chat,message])?;
        db.execute("INSERT INTO chat_offer_actions(conversation_id,remote_message_id,action,status,updated_at,agent_operation_id) VALUES(?1,'legacy_offer_request:9','接受出价','failed',0,'failed-offer')",[&chat])?;Ok(())
    }).unwrap();
    quote["messages"][0]["data"]["entity"]["status"] = json!(20);
    persist(&mut store, &id, &quote);
    assert_eq!(
        operation(&paths, id.as_str(), "failed-offer").unwrap()["data"]["state"],
        "failed"
    );
}

#[test]
fn several_changes_to_one_message_return_only_its_last_snapshot() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let checkpoint = list(&paths, &id, &chat)["meta"]["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    persist(&mut store, &id, &detail(1, "intermediate"));
    persist(&mut store, &id, &detail(1, "latest"));
    let output = query(
        &paths,
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(output["data"].as_array().unwrap().len(), 1);
    assert_eq!(output["data"][0]["body"], "latest");
}
