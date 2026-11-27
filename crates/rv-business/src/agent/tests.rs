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

#[test]
fn shop_tools_only_expose_rv_controlled_accounts() {
    for mode in [None, Some("rv"), Some("phone"), Some("to_phone")] {
        for phone_source in [false, true] {
            let (_dir, paths, mut store, id, chat) = fixture();
            store.business_transaction(|db| {
                if let Some(mode) = mode {
                    db.execute("INSERT INTO app_execution(app_id,mode,operation_id,updated_at) VALUES(?1,?2,'fixture-op',0)",params![id.as_str(),mode])?;
                }
                if phone_source {
                    db.execute("INSERT INTO app_token_sources(app_id,device_id) VALUES(?1,NULL)",[id.as_str()])?;
                }
                Ok(())
            }).unwrap();
            let eligible = !phone_source && !matches!(mode, Some("phone" | "to_phone"));
            let shops = query(
                &paths,
                "shops.list",
                None,
                None,
                None,
                &ListOptions::default(),
            )
            .unwrap();
            assert_eq!(
                shops["data"].as_array().unwrap().len(),
                usize::from(eligible),
                "mode={mode:?}, phone_source={phone_source}"
            );
            assert_eq!(
                query(
                    &paths,
                    "shops.get",
                    Some(id.as_str()),
                    None,
                    None,
                    &ListOptions::default()
                )
                .is_ok(),
                eligible
            );
            assert_eq!(
                query(
                    &paths,
                    "messages.list",
                    Some(id.as_str()),
                    Some(&chat),
                    None,
                    &ListOptions::default()
                )
                .is_ok(),
                eligible
            );
        }
    }
}

#[test]
fn shops_with_products_filter_uses_local_undeleted_products_only() {
    let (_dir, paths, mut store, id, _chat) = fixture();
    let options = ListOptions {
        has_products: true,
        ..Default::default()
    };
    let count = |options: &ListOptions| {
        query(&paths, "shops.list", None, None, None, options).unwrap()["data"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(count(&ListOptions::default()), 1);
    assert_eq!(count(&options), 0);
    store.business_transaction(|db| {
        db.execute_batch("CREATE TABLE IF NOT EXISTS vinted_products(app_id TEXT NOT NULL,product_id TEXT NOT NULL,payload TEXT NOT NULL,fetched_at INTEGER NOT NULL,PRIMARY KEY(app_id,product_id))")?;
        db.execute("INSERT INTO vinted_products VALUES(?1,'fixture-product',?2,0)",params![id.as_str(),json!({"id":1,"_rv_deleted":true}).to_string()])?;
        Ok(())
    }).unwrap();
    assert_eq!(count(&options), 0);
    store
        .business_transaction(|db| {
            db.execute(
                "UPDATE vinted_products SET payload=?1 WHERE app_id=?2",
                params![json!({"id":1}).to_string(), id.as_str()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(count(&options), 1);
    store.business_transaction(|db| {
        db.execute("INSERT INTO app_execution(app_id,mode,operation_id,updated_at) VALUES(?1,'phone','fixture-op',0)",[id.as_str()])?;
        Ok(())
    }).unwrap();
    assert_eq!(count(&options), 0);
}

#[test]
fn compact_responses_keep_only_relevant_fields_and_short_persistent_cursors() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let first = list(&paths, &id, &chat);
    let checkpoint = first["meta"]["checkpoint"].as_str().unwrap();
    assert_eq!(checkpoint.len(), 34);
    assert!(first.get("schema_version").is_none());
    assert!(first["meta"].get("has_more").is_none());
    assert!(first["meta"].get("next_cursor").is_none());
    assert!(first["meta"].get("source").is_none());
    assert!(first["data"][0].get("chat_id").is_none());
    assert!(first["data"][0].get("body_truncated").is_none());
    assert_eq!(first["data"][0]["kind"], "text");
    let message = first["data"][0]["id"].as_str().unwrap();
    let full = query(
        &paths,
        "messages.get",
        Some(id.as_str()),
        Some(&chat),
        Some(message),
        &ListOptions::default(),
    )
    .unwrap();
    assert!(full["meta"].get("checkpoint").is_none());
    let offers = query(
        &paths,
        "offers.list",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions::default(),
    )
    .unwrap();
    assert_eq!(offers["data"], json!([]));
    assert!(offers["meta"].get("checkpoint").is_none());
    persist(&mut store, &id, &detail(2, "later"));
    // A new store handle resolves the short handle without caller state or a daemon.
    let delta = query(
        &StorePaths::in_dir(paths.root.clone()),
        "messages.changes",
        Some(id.as_str()),
        Some(&chat),
        None,
        &ListOptions {
            since: Some(checkpoint.into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(delta["data"][0]["body"], "later");
    assert!(
        query(
            &paths,
            "messages.changes",
            Some(id.as_str()),
            Some("another-chat"),
            None,
            &ListOptions {
                since: Some(checkpoint.into()),
                ..Default::default()
            }
        )
        .is_err()
    );
}

fn add_shop(
    store: &mut WorkspaceStore,
    base: &AppId,
    paths: &StorePaths,
    id: &str,
    phone: bool,
) -> (AppId, String) {
    let new = AppId::from_idfv(id).unwrap();
    let device = AddressBook::load(paths.clone()).unwrap().connections()[0].id;
    store.sync_backups(device,"lt.manodrabuziai.fr",&json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","idfv":new.as_str(),"backup_id":format!("snapshot:{id}")}]})).unwrap();
    let mut instance = store.load(&new).unwrap();
    instance.metadata = store.load(base).unwrap().metadata;
    store.save(&instance).unwrap();
    store
        .save_auth(
            &new,
            &AppAuth {
                access_token: "fixture-only".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let mut value = detail(1, "hello");
    value["id"] = json!(id);
    value["messages"][0]["conversation_id"] = value["id"].clone();
    let plugin = crate::chat::strategy("lt.manodrabuziai.fr").unwrap();
    let batch = plugin
        .parse_detail(
            &store.load(&new).unwrap(),
            value["id"].as_str().unwrap(),
            &value,
        )
        .unwrap();
    let chat = batch.conversation.id.clone();
    store.business_transaction(|db| {
        crate::chat::tool_persist(db,&new,&batch)?;
        if phone { db.execute("INSERT INTO app_execution(app_id,mode,operation_id,updated_at) VALUES(?1,'phone','fixture',0)",[new.as_str()])?; }
        Ok(())
    }).unwrap();
    (new, chat)
}

#[test]
fn batch_reads_page_across_rv_shops_and_filter_incoming_without_leaking_phone_shops() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let (second, _) = add_shop(
        &mut store,
        &id,
        &paths,
        "E9B6DCE0-B4CF-4E72-BBD5-72512162209F",
        false,
    );
    let (phone, _) = add_shop(
        &mut store,
        &id,
        &paths,
        "55804563-5D49-4465-93BF-88C162899306",
        true,
    );
    let mut outgoing = detail(2, "seller-reply");
    outgoing["messages"][0]["sender_id"] = json!("123");
    persist(&mut store, &id, &outgoing);
    let mut options = ListOptions {
        all_shops: true,
        incoming: true,
        limit: 1,
        ..Default::default()
    };
    let first = query(&paths, "messages.list", None, None, None, &options).unwrap();
    assert_eq!(first["data"].as_array().unwrap().len(), 1);
    assert_eq!(first["meta"]["has_more"], true);
    assert!(first["meta"].get("checkpoint").is_none());
    options.cursor = Some(first["meta"]["next_cursor"].as_str().unwrap().into());
    let last = query(&paths, "messages.list", None, None, None, &options).unwrap();
    assert!(last["meta"].get("has_more").is_none());
    let rows = [&first["data"][0], &last["data"][0]];
    assert!(rows.iter().any(|r| r["shop_id"] == id.as_str()));
    assert!(rows.iter().any(|r| r["shop_id"] == second.as_str()));
    for row in rows {
        assert_ne!(row["shop_id"], phone.as_str());
        assert_eq!(row["direction"], "incoming");
        assert_ne!(row["body"], "seller-reply");
    }
    options.incoming = false;
    assert!(query(&paths, "messages.list", None, None, None, &options).is_err());
    assert!(
        query(
            &paths,
            "messages.list",
            Some(id.as_str()),
            Some(&chat),
            None,
            &options
        )
        .is_err()
    );
}

#[tokio::test]
async fn batch_refresh_uses_existing_sync_targets_and_reports_partial_failures() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let (second, _) = add_shop(
        &mut store,
        &id,
        &paths,
        "E9B6DCE0-B4CF-4E72-BBD5-72512162209F",
        false,
    );
    let (phone, _) = add_shop(
        &mut store,
        &id,
        &paths,
        "55804563-5D49-4465-93BF-88C162899306",
        true,
    );
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let failing = second.as_str().to_owned();
    let result = batch::refresh_with(
        &paths,
        "offers.list",
        None,
        None,
        &ListOptions {
            all_shops: true,
            ..Default::default()
        },
        move |shop, thread| {
            recorded
                .lock()
                .unwrap()
                .push((shop.clone(), thread.clone()));
            let failing = failing.clone();
            async move {
                if shop == failing {
                    Err(ToolError::new("sync_failed", "fixture failure", 6))
                } else {
                    Ok(success(json!({"state":"completed"}), json!({})))
                }
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(result["meta"]["checked_shops"], 2);
    assert_eq!(result["meta"]["partial"], true);
    assert_eq!(result["meta"]["errors"].as_array().unwrap().len(), 1);
    assert_eq!(result["meta"]["errors"][0]["shop_id"], second.as_str());
    let calls = calls.lock().unwrap();
    assert!(calls.contains(&(id.as_str().to_owned(), None)));
    assert!(calls.contains(&(id.as_str().to_owned(), Some(chat))));
    assert!(!calls.iter().any(|(shop, _)| shop == phone.as_str()));
    assert_eq!(
        calls
            .iter()
            .filter(|(shop, _)| shop == second.as_str())
            .count(),
        1
    );
}

#[test]
fn batch_page_detects_concurrent_message_and_conversation_updates() {
    let (_dir, paths, mut store, id, _chat) = fixture();
    persist(&mut store, &id, &detail(2, "second"));
    let options = ListOptions {
        all_shops: true,
        limit: 1,
        ..Default::default()
    };
    let first = query(&paths, "messages.list", None, None, None, &options).unwrap();
    persist(&mut store, &id, &detail(3, "newest"));
    let next = ListOptions {
        cursor: Some(first["meta"]["next_cursor"].as_str().unwrap().into()),
        ..options.clone()
    };
    assert_eq!(
        query(&paths, "messages.list", None, None, None, &next)
            .unwrap_err()
            .code,
        "cursor_stale"
    );
    let fresh = query(&paths, "messages.list", None, None, None, &options).unwrap();
    persist(
        &mut store,
        &id,
        &detail(2, "edited without changing timestamp"),
    );
    let next = ListOptions {
        cursor: Some(fresh["meta"]["next_cursor"].as_str().unwrap().into()),
        ..options
    };
    assert_eq!(
        query(&paths, "messages.list", None, None, None, &next)
            .unwrap_err()
            .code,
        "cursor_stale"
    );
}

#[test]
fn offer_summary_includes_decision_fields_without_repeated_message_text() {
    let (_dir, paths, mut store, id, chat) = fixture();
    let mut quote = detail(9, "unused");
    quote["messages"][0]["message_type"] = json!("legacy_offer_request");
    quote["messages"][0]["data"] = json!({"id":9,"entity":{"offer_request_id":9,"transaction_id":1001,"current":true,"status":10,"price":{"amount":"25.00","currency_code":"EUR"}}});
    persist(&mut store, &id, &quote);
    let result = query(
        &paths,
        "offers.list",
        None,
        None,
        None,
        &ListOptions {
            all_shops: true,
            status: Some("pending".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let offer = &result["data"][0];
    assert_eq!(offer["shop_id"], id.as_str());
    assert_eq!(offer["chat_id"], chat);
    assert_eq!(offer["buyer"], "Emma");
    assert_eq!(offer["offer"]["amount"], "25.00");
    assert_eq!(offer["offer"]["currency"], "EUR");
    assert_eq!(offer["offer"]["state"], "pending");
    assert_eq!(offer["offer"]["current"], true);
    assert!(offer["offer"]["actions"].is_array());
    for key in ["body", "kind", "attachment_count"] {
        assert!(offer.get(key).is_none());
    }
    assert!(result["meta"].get("checkpoint").is_none());
}
