use super::*;
use crate::{AddressBook, Connection, StoreError, StorePaths};
use serde_json::json;
const ID: &str = "C9EB7804-2062-4519-AC8D-6F68972574F3";
fn fixture() -> (WorkspaceStore, Connection, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let mut book = AddressBook::load(paths.clone()).unwrap();
    let device = Connection::new("phone", "phone", 5900);
    book.upsert(device.clone());
    book.save().unwrap();
    (WorkspaceStore::open(&paths).unwrap(), device, dir)
}
fn result(id: &str) -> serde_json::Value {
    json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"backup_id":"snapshot:1","kind":"snapshot","display_name":"店铺法国","note":"每日检查商品与消息","idfv":id,"future_field":{"a":1}}]})
}
#[test]
fn home_search_matches_all_backup_titles_and_content_and_tracks_edits() {
    let (mut store,device,_dir)=fixture();
    let id=AppId::from_idfv(ID).unwrap();
    let mut catalogue=json!({"bundle_id":"lt.manodrabuziai.fr","backups":[
        {"kind":"snapshot","backup_id":"snapshot:first","idfv":ID,"display_name":"UniqueArchive","note":"mail@example.com 两字 50% x_y \"q\""},
        {"kind":"snapshot","backup_id":"snapshot:second","idfv":ID,"display_name":"Another backup","content":"SecondContent"}
    ]});
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&catalogue).unwrap();
    let mut app=store.load(&id).unwrap();app.title="Local title".into();app.note.clear();store.save(&app).unwrap();
    for text in ["UniqueArchive","mail@example.com","两字","%","_","\"","SecondContent","backup"] {
        let rows=store.list(&AppQuery{text,..Default::default()}).unwrap();
        assert_eq!(rows.len(),1,"{text}");
        assert_eq!(rows[0].id,id);
        assert_eq!(store.list_for_ids(&AppQuery{text,filter:AppFilter::Phone,..Default::default()},std::slice::from_ref(&id)).unwrap().len(),1);
    }
    assert!(store.list(&AppQuery{text:"not-present",..Default::default()}).unwrap().is_empty());
    catalogue["backups"][0]["display_name"]=json!("RenamedBackup");
    catalogue["backups"][0]["note"]=json!("updated-backup-text");
    catalogue["backups"].as_array_mut().unwrap().pop();
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&catalogue).unwrap();
    for text in ["UniqueArchive","mail@example.com","SecondContent"] {
        assert!(store.list(&AppQuery{text,..Default::default()}).unwrap().is_empty(),"old {text} must leave index");
    }
    assert_eq!(store.list(&AppQuery{text:"updated-backup-text",..Default::default()}).unwrap().len(),1);
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&json!({"bundle_id":"lt.manodrabuziai.fr","backups":[]})).unwrap();
    assert!(store.list(&AppQuery{text:"RenamedBackup",..Default::default()}).unwrap().is_empty());
}

#[test]
fn backup_search_backfills_existing_version_15_catalogues_without_reimporting() {
    let (mut store,device,dir)=fixture();
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&result(ID)).unwrap();
    let id=AppId::from_idfv(ID).unwrap();
    let mut app=store.load(&id).unwrap();app.title="Local title".into();app.note.clear();store.save(&app).unwrap();
    store.save_auth(&id,&AppAuth{access_token:"preserved".into(),..Default::default()}).unwrap();
    let task=store.ensure_stopped_task(&id,"keepalive",&TaskSpec::new("refresh","@every 20d")).unwrap();
    let before=store.load(&id).unwrap();
    store.db.execute_batch("DROP TRIGGER app_backup_search_insert; DROP TRIGGER app_backup_search_update; DROP TRIGGER app_backup_search_delete; DROP TABLE app_backup_search; PRAGMA user_version=15;").unwrap();
    drop(store);
    let store=WorkspaceStore::open(&StorePaths::in_dir(dir.path().into())).unwrap();
    assert_eq!(store.list(&AppQuery{text:"每日检查",..Default::default()}).unwrap().len(),1);
    assert_eq!(store.load(&id).unwrap().revision,before.revision);
    assert_eq!(store.auth(&id).unwrap().unwrap().access_token,"preserved");
    assert_eq!(store.task(&task.id).unwrap(),task);
    assert!(store.app_state_info(&id).unwrap().is_none());
}

#[test]
fn ownership_filters_include_directory_entries_as_phone_and_compose_with_search() {
    let (mut store,device,_dir)=fixture();
    let ids:Vec<_>=(0..3).map(|_|AppId::from_idfv(&uuid::Uuid::new_v4().to_string()).unwrap()).collect();
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&json!({"bundle_id":"lt.manodrabuziai.fr","backups":ids.iter().map(|id|
        json!({"kind":"snapshot","idfv":id.as_str(),"backup_id":format!("snapshot:{}",id.as_str()),"display_name":"店铺法国"})).collect::<Vec<_>>()})).unwrap();
    for id in &ids[..2] {store.save_auth(id,&AppAuth {access_token:"fixture".into(),..Default::default()}).unwrap();}
    store.set_token_source(&ids[1],TokenSource::Phone(Some(device.id))).unwrap();
    let rv=store.list(&AppQuery{filter:AppFilter::Rv,..Default::default()}).unwrap();
    assert_eq!(rv.iter().map(|app|&app.id).collect::<Vec<_>>(),vec![&ids[0]]);
    let phone=store.list(&AppQuery{filter:AppFilter::Phone,..Default::default()}).unwrap();
    assert_eq!(phone.len(),2);
    assert!(phone.iter().any(|app|app.id==ids[2]));
    assert!(store.list(&AppQuery{filter:AppFilter::Rv,text:"missing",..Default::default()}).unwrap().is_empty());
    assert_eq!(store.list_for_ids(&AppQuery{filter:AppFilter::Phone,text:"法国",..Default::default()},&ids[..1]).unwrap().len(),0);
    store.set_token_source(&ids[1],TokenSource::Rv).unwrap();
    assert_eq!(store.list_for_ids(&AppQuery{filter:AppFilter::Rv,..Default::default()},&ids[1..2]).unwrap().len(),1);
}

#[test]
fn scoped_list_applies_search_and_filters_without_returning_other_ids() {
    let (mut store,device,_dir)=fixture();
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&result(ID)).unwrap();
    let id=AppId::from_idfv(ID).unwrap();
    assert_eq!(store.list_for_ids(&AppQuery::default(),std::slice::from_ref(&id)).unwrap().len(),1);
    assert!(store.list_for_ids(&AppQuery {filter:AppFilter::Favorites,..Default::default()},std::slice::from_ref(&id)).unwrap().is_empty());
    let mut app=store.load(&id).unwrap();app.favorite=true;app.tags=vec!["tag".into()];store.save(&app).unwrap();
    assert_eq!(store.list_for_ids(&AppQuery {text:"法国",filter:AppFilter::Favorites,tag:Some("tag"),..Default::default()},std::slice::from_ref(&id)).unwrap().len(),1);
    assert!(store.list_for_ids(&AppQuery {text:"missing",..Default::default()},std::slice::from_ref(&id)).unwrap().is_empty());
    let other=AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F4").unwrap();
    assert!(store.list_for_ids(&AppQuery::default(),&[other]).unwrap().is_empty());
    let events=crate::events::workspace_bus(&StorePaths::in_dir(_dir.path().into())).unwrap().subscribe::<crate::events::WorkspaceChanged>();
    store.set_token_source(&id,TokenSource::Phone(Some(device.id))).unwrap();
    while events.try_recv().is_ok() {}
    store.set_token_source(&id,TokenSource::Rv).unwrap();
    let event=events.try_recv().unwrap();
    assert!(event.changes.iter().all(|change|change.app_id.as_deref()==Some(id.as_str())),"source deletion must retain its IDFV");
}
#[test]
fn existing_database_upgrades_before_backup_sync_without_losing_local_data() {
    let (mut store, device, dir) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let mut app = store.load(&id).unwrap();
    app.note = "保留本地备注".into();
    store.save(&app).unwrap();
    // Version 3 installed before dismissal support did not have this table.
    store
        .db
        .execute_batch("DROP TABLE app_dismissed; PRAGMA user_version=3;")
        .unwrap();
    drop(store);
    let paths = StorePaths::in_dir(dir.path().into());
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let report = store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    assert_eq!(report.created, 0);
    assert_eq!(report.linked, 1);
    assert_eq!(store.load(&id).unwrap().note, "保留本地备注");
    assert_eq!(
        AddressBook::load(paths.clone())
            .unwrap()
            .get(device.id)
            .unwrap()
            .name,
        device.name
    );
    store.delete_app(&id).unwrap();
    // Fresh version-3 databases already included the table; upgrading must
    // preserve dismissal records instead of recreating or clearing them.
    store.db.pragma_update(None, "user_version", 3).unwrap();
    drop(store);
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let report = store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    assert_eq!(report.created, 0);
    assert!(store.list(&AppQuery::default()).unwrap().is_empty());
}
#[test]
fn backup_is_only_creation_source_idfv_deduplicates_and_keeps_local_edits() {
    let (mut store, device, _) = fixture();
    let r = store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    assert_eq!(r.created, 1);
    let id = AppId::from_idfv(ID).unwrap();
    let mut app = store.load(&id).unwrap();
    app.tags = vec!["工作".into(), "工作".into()];
    app.note = "本地备注".into();
    app.metadata = json!({"market":"FR","extra":42}).to_string();
    store.save(&app).unwrap();
    let r = store
        .sync_backups(
            device.id,
            "lt.manodrabuziai.fr",
            &result(&ID.to_lowercase()),
        )
        .unwrap();
    assert_eq!(r.created, 0);
    let app = store.load(&id).unwrap();
    assert_eq!(app.tags, vec!["工作"]);
    assert_eq!(app.note, "本地备注");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&app.metadata).unwrap()["extra"],
        42
    );
    let backups = store.backups(&id).unwrap();
    assert_eq!(backups.len(), 1);
    assert!(backups[0].metadata.contains("future_field"));
}
#[test]
fn same_phone_same_bundle_can_have_multiple_idfv_and_references() {
    let (mut store, device, _) = fixture();
    let mut r = result(ID);
    let mut row = r["backups"][0].clone();
    row["idfv"] = json!("7A70B21A-2F9D-4F66-81C4-6D21355758D7");
    row["backup_id"] = json!("snapshot:2");
    r["backups"].as_array_mut().unwrap().push(row);
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &r)
        .unwrap();
    assert_eq!(store.list(&AppQuery::default()).unwrap().len(), 2);
}
#[test]
fn baselines_and_missing_idfv_do_not_create_cards_and_failure_rolls_back() {
    let (mut store, device, _) = fixture();
    let mut r = result(ID);
    r["backups"][0]["idfv"] = serde_json::Value::Null;
    r["backups"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"baseline","backup_id":"baseline:1"}));
    let report = store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &r)
        .unwrap();
    assert_eq!(report.missing_idfv, 1);
    assert_eq!(report.baselines, 1);
    assert!(store.list(&AppQuery::default()).unwrap().is_empty());
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let mut broken = result(ID);
    broken["backups"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"bad"}));
    assert!(
        store
            .sync_backups(device.id, "lt.manodrabuziai.fr", &broken)
            .is_err()
    );
    assert_eq!(
        store.backups(&AppId::from_idfv(ID).unwrap()).unwrap().len(),
        1
    );
}
#[test]
fn full_text_search_supports_chinese_short_queries_tags_and_literal_operators() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let mut app = store.load(&AppId::from_idfv(ID).unwrap()).unwrap();
    app.tags = vec!["法国".into()];
    app.metadata = json!({"market":"France","nested":"独立策略业务信息"}).to_string();
    app.favorite = true;
    store.save(&app).unwrap();
    for q in ["检查商品", "店铺", "France", "策略业务", "\""] {
        let found = store
            .list(&AppQuery {
                text: q,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(found.len(), 1, "{q}");
    }
    assert_eq!(
        store
            .list(&AppQuery {
                tag: Some("法国"),
                filter: AppFilter::Favorites,
                ..Default::default()
            })
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .list(&AppQuery {
                text: "%",
                ..Default::default()
            })
            .unwrap()
            .is_empty()
    );
}
#[test]
fn tag_choices_remain_available_when_cards_are_filtered_out() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let mut app = store.load(&AppId::from_idfv(ID).unwrap()).unwrap();
    app.tags = vec!["工作".into(), "法国".into(), "工作".into()];
    app.archived = true;
    store.save(&app).unwrap();
    assert!(store.list(&AppQuery::default()).unwrap().is_empty());
    assert_eq!(store.tags().unwrap(), vec!["工作", "法国"]);
}
#[test]
fn stale_updates_and_cross_bundle_identity_collisions_are_rejected() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let app = store.load(&AppId::from_idfv(ID).unwrap()).unwrap();
    store.save(&app).unwrap();
    assert!(matches!(store.save(&app), Err(crate::StoreError::Conflict)));
    let mut r = result(ID);
    r["bundle_id"] = json!("other.app");
    assert!(store.sync_backups(device.id, "other.app", &r).is_err());
}
#[test]
fn profile_credentials_are_encrypted_and_tasks_do_not_require_a_device_link() {
    let (mut store, device, dir) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let profile = json!({"bundle_id":"lt.manodrabuziai.fr","idfv":ID,"supported":true,"metadata":{"user_id":123,"market":"FR","session":"unknown"},"credentials":{"access_token":"fixture-access-secret","refresh_token":"fixture-refresh-secret","headers":{}}});
    store.import_profile(&id, &profile).unwrap();
    assert_eq!(
        store.auth(&id).unwrap().unwrap().access_token,
        "fixture-access-secret"
    );
    assert!(
        !store
            .load(&id)
            .unwrap()
            .metadata
            .contains("fixture-access-secret")
    );
    assert!(
        store
            .list(&AppQuery {
                text: "fixture-access-secret",
                ..Default::default()
            })
            .unwrap()
            .is_empty()
    );
    let bytes: Vec<u8> = store
        .db
        .query_row(
            "SELECT encrypted FROM app_auth WHERE app_id=?1",
            [ID],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!bytes.windows(21).any(|s| s == b"fixture-access-secret"));
    store
        .sync_backups(
            device.id,
            "lt.manodrabuziai.fr",
            &json!({"bundle_id":"lt.manodrabuziai.fr","backups":[]}),
        )
        .unwrap();
    assert!(store.backups(&id).unwrap().is_empty());
    let task = store.start_task(&id, "session").unwrap();
    assert!(store.start_task(&id, "inbox").is_err());
    store
        .finish_task(&task, "completed", &json!({"session_status":"有效"}))
        .unwrap();
    let reopened = WorkspaceStore::open(&StorePaths::in_dir(dir.path().into())).unwrap();
    assert_eq!(reopened.tasks(&id).unwrap()[0].status, "completed");
    assert!(reopened.auth(&id).unwrap().is_some());
    let mut mismatch = profile;
    mismatch["idfv"] = json!("7A70B21A-2F9D-4F66-81C4-6D21355758D7");
    assert!(store.import_profile(&id, &mismatch).is_err());
}
#[test]
fn plugin_fallback_and_vinted_projection_never_fabricate_business_state() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let app = store.load(&AppId::from_idfv(ID).unwrap()).unwrap();
    let registry = strategies::StrategyRegistry::default();
    let vinted = registry.for_bundle(&app.bundle_id).project(&app, 1);
    assert_eq!(vinted.action_label, "查看店铺");
    assert_eq!(vinted.facts[0].value, "尚未检测");
    assert_eq!(vinted.facts[1].value, "—");
    assert!(vinted.facts.iter().all(|fact| fact.label != "备份"));
    assert_eq!(
        registry
            .for_bundle("unknown.app")
            .project(&app, 1)
            .action_label,
        "查看环境"
    );
}

#[test]
fn task_commit_rolls_back_credentials_and_projection_when_terminal_write_fails() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let auth = AppAuth {
        access_token: "old".into(),
        refresh_token: Some("old-refresh".into()),
        headers: Default::default(),
        ..AppAuth::default()
    };
    store.save_auth(&id, &auth).unwrap();
    let task = store.start_task(&id, "refresh").unwrap();
    let rotated = AppAuth {
        access_token: "new".into(),
        ..auth
    };
    let revision = store.load(&id).unwrap().revision;
    assert!(
        store
            .complete_task(
                &id,
                &task,
                "invalid",
                &json!({}),
                Some(&rotated),
                Some(&json!({"login":"changed"}))
            )
            .is_err()
    );
    assert_eq!(store.auth(&id).unwrap().unwrap().access_token, "old");
    assert_eq!(store.load(&id).unwrap().revision, revision);
    assert_eq!(store.tasks(&id).unwrap()[0].status, "running");
    store
        .complete_task(
            &id,
            &task,
            "completed",
            &json!({}),
            Some(&rotated),
            Some(&json!({"login":"changed"})),
        )
        .unwrap();
    assert_eq!(store.auth(&id).unwrap().unwrap().access_token, "new");
    assert_eq!(store.tasks(&id).unwrap()[0].status, "completed");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&store.load(&id).unwrap().metadata).unwrap()["login"],
        "changed"
    );
}

#[test]
fn old_unknown_history_does_not_block_explicit_retry_or_overwrite_rotated_credentials() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let auth = AppAuth {
        access_token: "rotated".into(),
        refresh_token: Some("rotated-refresh".into()),
        headers: Default::default(),
        ..AppAuth::default()
    };
    store.save_auth(&id, &auth).unwrap();
    store.import_profile(&id,&json!({"bundle_id":"lt.manodrabuziai.fr","idfv":ID,"supported":true,"metadata":{},"credentials":{"access_token":"historical","refresh_token":"historical-refresh"}})).unwrap();
    assert_eq!(store.auth(&id).unwrap().unwrap().access_token, "rotated");
    let task = store.start_task(&id, "refresh").unwrap();
    store
        .db
        .execute("UPDATE tasks SET deadline=0 WHERE id=?1", [&task])
        .unwrap();
    let retry=store.start_task(&id,"refresh").unwrap();
    assert_eq!(store.task(&task).unwrap().status,"unknown");
    store.finish_task(&retry,"completed",&json!({})).unwrap();
    for _ in 0..51 {
        let query = store.start_task(&id, "session").unwrap();
        store.finish_task(&query, "completed", &json!({})).unwrap();
    }
    assert!(
        store
            .tasks(&id)
            .unwrap()
            .iter()
            .all(|task| task.kind != "refresh")
    );
    assert!(store.start_task(&id,"refresh").is_ok());
}

#[test]
fn explicit_card_deletion_removes_links_and_prevents_phone_sync_resurrection() {
    let (mut store, device, _dir) = fixture();
    let id = AppId::from_idfv(ID).unwrap();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    store.delete_app(&id).unwrap();
    assert!(store.load(&id).is_err());
    assert!(store.backups(&id).unwrap().is_empty());
    assert!(store.list(&AppQuery::default()).unwrap().is_empty());
    let report = store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    assert_eq!(report.created, 0);
    assert!(store.list(&AppQuery::default()).unwrap().is_empty());
    let other = "7A70B21A-2F9D-4F66-81C4-6D21355758D7";
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(other))
        .unwrap();
    assert!(store.load(&AppId::from_idfv(other).unwrap()).is_ok());
}

#[test]
fn browsing_records_usage_without_changing_content_timestamp_or_revision() {
    let (mut store, device, _dir) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let before = store.load(&id).unwrap();
    store.record_use(&id, before.updated_at + 100).unwrap();
    store.record_use(&id, before.updated_at + 200).unwrap();
    let after = store.load(&id).unwrap();
    assert_eq!(after.last_used_at, Some(before.updated_at + 200));
    assert_eq!(after.updated_at, before.updated_at);
    assert_eq!(after.revision, before.revision);
    // Reading never invalidates a concurrently opened editor.
    store.save(&before).unwrap();
    assert_eq!(store.load(&id).unwrap().last_used_at, after.last_used_at);
}

#[test]
fn proxy_binding_is_persistent_idfv_scoped_and_bound_proxy_cannot_be_deleted() {
    let (mut store, device, dir) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    let proxy = SocksProxy {
        protocol: Default::default(),
        front_proxy_id: None,
        id: uuid::Uuid::new_v4().to_string(),
        name: "France".into(),
        host: "127.0.0.1".into(),
        port: 1080,
        username: "account".into(),
        password: "proxy-secret".into(),
        mode: ProxyMode::Exclusive,
        ip: Default::default(),
    };
    store.save_proxy(&proxy).unwrap();
    store.bind_proxy(&id, Some(&proxy.id)).unwrap();
    assert!(store.delete_proxy(&proxy.id).is_err());
    let encrypted: Vec<u8> = store
        .db
        .query_row("SELECT encrypted FROM socks_proxies", [], |r| r.get(0))
        .unwrap();
    assert!(!String::from_utf8_lossy(&encrypted).contains("proxy-secret"));
    drop(store);
    let paths = StorePaths::in_dir(dir.path().into());
    let mut store = WorkspaceStore::open(&paths).unwrap();
    assert_eq!(
        store.proxy_for_app(&id).unwrap().unwrap().password,
        "proxy-secret"
    );
    // Re-syncing snapshots does not change the fixed network exit.
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    assert_eq!(store.proxy_binding(&id).unwrap(), Some(proxy.id.clone()));
    let mut app = store.load(&id).unwrap();
    let revision = app.revision;
    app.title = "rollback".into();
    assert!(store.save_with_proxy(&app, Some("missing")).is_err());
    assert_eq!(store.load(&id).unwrap().revision, revision);
    store.bind_proxy(&id, None).unwrap();
    store.delete_proxy(&proxy.id).unwrap();
    assert!(store.proxy_for_app(&id).unwrap().is_none());
}
#[test]
fn profile_preserves_expiry_and_unknown_credentials_only_in_encrypted_auth() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    store.import_profile(&id,&json!({"bundle_id":"lt.manodrabuziai.fr","idfv":ID,"supported":true,
        "metadata":{"exp":2000000000},"credentials":{"access_token":"token-private","refresh_token":"refresh-private",
        "future":{"nested":"extra-private"},"expire_time":"raw-expiry"}})).unwrap();
    let auth = store.auth(&id).unwrap().unwrap();
    assert_eq!(auth.expires_at, Some(2000000000));
    assert_eq!(auth.extra["future"]["nested"], "extra-private");
    assert_eq!(
        serde_json::to_value(&auth).unwrap()["expire_time"],
        "raw-expiry"
    );
    let metadata = store.load(&id).unwrap().metadata;
    assert!(!metadata.contains("private"));
    let encrypted: Vec<u8> = store
        .db
        .query_row("SELECT encrypted FROM app_auth", [], |r| r.get(0))
        .unwrap();
    assert!(!String::from_utf8_lossy(&encrypted).contains("extra-private"));
}

#[test]
fn profile_supplements_matching_tokens_but_never_attaches_old_expiry_to_rotated_tokens() {
    let (mut store, device, _) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    store
        .save_auth(
            &id,
            &AppAuth {
                access_token: "same".into(),
                refresh_token: Some("same-refresh".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let profile = json!({"bundle_id":"lt.manodrabuziai.fr","idfv":ID,"supported":true,"metadata":{"exp":"2000000000"},
        "credentials":{"access_token":"same","refresh_token":"same-refresh","extra":{"version":1}}});
    store.import_profile(&id, &profile).unwrap();
    let mut rotated = store.auth(&id).unwrap().unwrap();
    assert_eq!(rotated.expires_at, Some(2000000000));
    assert_eq!(rotated.extra["extra"]["version"], 1);
    rotated.access_token = "rotated".into();
    rotated.refresh_token = Some("rotated-refresh".into());
    rotated.expires_at = Some(2100000000);
    store.save_auth(&id, &rotated).unwrap();
    store.import_profile(&id, &profile).unwrap();
    let retained = store.auth(&id).unwrap().unwrap();
    assert_eq!(retained.access_token, "rotated");
    assert_eq!(retained.expires_at, Some(2100000000));
}

#[test]
fn explicit_reimport_restores_selected_deleted_card_without_restoring_other_dismissals() {
    let (mut store, device, _dir) = fixture();
    let id = AppId::from_idfv(ID).unwrap();
    let other = AppId::from_idfv("7A70B21A-2F9D-4F66-81C4-6D21355758D7").unwrap();
    let backup = format!("snapshot:{}", id.as_str());
    let mut catalog = result(ID);
    catalog["backups"][0]["backup_id"] = json!(backup);
    let mut row = catalog["backups"][0].clone();
    row["idfv"] = json!(other.as_str());
    row["backup_id"] = json!(format!("snapshot:{}", other.as_str()));
    catalog["backups"].as_array_mut().unwrap().push(row);
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &catalog)
        .unwrap();
    store.delete_app(&id).unwrap();
    store.delete_app(&other).unwrap();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &catalog)
        .unwrap();
    assert!(store.list(&AppQuery::default()).unwrap().is_empty());
    store
        .reimport_backup(device.id, "lt.manodrabuziai.fr", &catalog, &id, &backup)
        .unwrap();
    assert!(store.load(&id).is_ok());
    assert!(store.load(&other).is_err());
    assert_eq!(store.backups(&id).unwrap().len(), 1);
    store.delete_app(&id).unwrap();
    let mut broken = catalog.clone();
    broken["backups"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"bad"}));
    assert!(
        store
            .reimport_backup(device.id, "lt.manodrabuziai.fr", &broken, &id, &backup)
            .is_err()
    );
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &catalog)
        .unwrap();
    assert!(store.load(&id).is_err());
}

#[test]
fn token_expiry_projection_uses_actual_times_and_never_invents_opaque_refresh_expiry() {
    use base64::Engine as _;
    let jwt = |expiry: i64| {
        format!(
            "header.{}.signature",
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(json!({"exp":expiry}).to_string())
        )
    };
    let mut auth = AppAuth {
        access_token: jwt(1_800_000_100),
        refresh_token: Some(jwt(1_802_000_100)),
        ..Default::default()
    };
    assert_eq!(
        auth.token_expirations(),
        TokenExpirations {
            access: Some(1_800_000_100),
            refresh: Some(1_802_000_100)
        }
    );
    auth.expires_at = Some(1_800_000_200);
    assert_eq!(auth.token_expirations().access, Some(1_800_000_200));
    auth.refresh_token = Some("opaque-token".into());
    assert_eq!(auth.token_expirations().refresh, None);
    auth.extra
        .insert("refresh_token_expires_in".into(), json!(3600));
    assert_eq!(auth.token_expirations().refresh, None);
    auth.extra
        .insert("credentials_received_at".into(), json!(1_800_000_000));
    assert_eq!(auth.token_expirations().refresh, Some(1_800_003_600));
    auth.extra
        .insert("refresh_token_expires_at".into(), json!(1_800_005_000));
    assert_eq!(auth.token_expirations().refresh, Some(1_800_005_000));
    auth.refresh_token = None;
    assert_eq!(auth.token_expirations().refresh, None);
    let malformed = AppAuth {
        access_token: "not.jwt".into(),
        refresh_token: Some("a.invalid.c".into()),
        ..Default::default()
    };
    assert_eq!(malformed.token_expirations(), TokenExpirations::default());
}

#[test]
fn committed_changes_are_immediate_scoped_and_readable_from_another_connection() {
    use crate::events::*;
    let (mut store, device, dir) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let events = workspace_bus(&paths)
        .unwrap()
        .subscribe::<WorkspaceChanged>();
    store
        .business_transaction(|db| {
            db.execute(
                "UPDATE app_instances SET note='committed' WHERE id=?1",
                [ID],
            )?;
            db.execute("UPDATE app_instances SET title='updated' WHERE id=?1", [ID])?;
            assert!(events.try_recv().is_err());
            Ok(())
        })
        .unwrap();
    let event = events.try_recv().unwrap();
    assert_eq!(event.changes.len(), 1);
    assert_eq!(event.changes[0].domain, ChangeDomain::Apps);
    assert_eq!(event.changes[0].app_id.as_deref(), Some(ID));
    let reader = WorkspaceStore::open(&paths).unwrap();
    assert_eq!(
        reader.load(&AppId::from_idfv(ID).unwrap()).unwrap().note,
        "committed"
    );
    let failed: Result<(), StoreError> = store.business_transaction(|db| {
        db.execute("UPDATE app_instances SET note='rollback' WHERE id=?1", [ID])?;
        Err(StoreError::Conflict)
    });
    assert!(failed.is_err());
    assert!(events.try_recv().is_err());
    drop(store);
    assert!(events.try_recv().is_err());
    assert_eq!(
        reader.load(&AppId::from_idfv(ID).unwrap()).unwrap().note,
        "committed"
    );
}

#[test]
fn nested_profile_savepoint_failure_does_not_publish_credentials() {
    use crate::events::*;
    let (mut store, device, dir) = fixture();
    store
        .sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID))
        .unwrap();
    let id = AppId::from_idfv(ID).unwrap();
    // Force the final app save to fail after its nested credential save succeeds.
    store.db.execute_batch("CREATE TRIGGER fail_profile BEFORE UPDATE ON app_instances BEGIN SELECT RAISE(ABORT,'test failure'); END;").unwrap();
    let paths = StorePaths::in_dir(dir.path().into());
    let events = workspace_bus(&paths)
        .unwrap()
        .subscribe::<WorkspaceChanged>();
    let profile = json!({"bundle_id":"lt.manodrabuziai.fr","idfv":ID,"supported":true,"credentials":{"access_token":"test-token","refresh_token":"test-refresh"},"metadata":{}});
    assert!(store.import_profile(&id, &profile).is_err());
    assert!(store.auth(&id).unwrap().is_none());
    assert!(events.try_recv().is_err());
    // A later committed mutation must not leak rolled-back credential changes.
    store.db.execute_batch("DROP TRIGGER fail_profile").unwrap();
    let app = store.load(&id).unwrap();
    store.save(&app).unwrap();
    let event = events.try_recv().unwrap();
    assert!(event.changes.iter().all(|c| c.domain == ChangeDomain::Apps));
}

#[test]
fn initial_batch_proxy_assignment_is_atomic_and_preserves_existing_choices() {
    let (mut store, device, _dir) = fixture();
    store.sync_backups(device.id, "lt.manodrabuziai.fr", &result(ID)).unwrap();
    let a = AppId::from_idfv(ID).unwrap();
    let b = AppId::from_idfv("D9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    store.sync_backups(device.id, "lt.manodrabuziai.fr", &result(b.as_str())).unwrap();
    let proxy = SocksProxy { protocol: Default::default(), front_proxy_id: None, id: uuid::Uuid::new_v4().to_string(), name: "batch".into(), host: "127.0.0.1".into(), port: 1080, username: String::new(), password: String::new(), mode: ProxyMode::Shared, ip: Default::default() };
    let mut existing = proxy.clone(); existing.id = uuid::Uuid::new_v4().to_string();
    store.save_proxy(&proxy).unwrap(); store.save_proxy(&existing).unwrap();
    store.bind_proxy(&a, Some(&existing.id)).unwrap();
    let missing = AppId::from_idfv("E9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    assert!(store.bind_initial_proxies(&[b.clone(), missing], &proxy.id).is_err());
    assert!(store.proxy_binding(&b).unwrap().is_none());
    assert!(store.bind_initial_proxies(&[b.clone()], "deleted-proxy").is_err());
    store.bind_initial_proxies(&[a.clone(), b.clone()], &proxy.id).unwrap();
    assert_eq!(store.proxy_binding(&a).unwrap(), Some(existing.id));
    assert_eq!(store.proxy_binding(&b).unwrap(), Some(proxy.id));
}

#[test]
fn unchanged_phone_catalogue_does_not_rewrite_links_or_publish_events() {
    use crate::events::*;
    let (mut store,device,dir)=fixture();
    let snapshot=result(ID);
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap();
    let before=store.db.total_changes();
    let receiver=workspace_bus(&StorePaths::in_dir(dir.path().into())).unwrap().subscribe::<WorkspaceChanged>();
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap();
    assert_eq!(store.db.total_changes(),before,"identical catalogue must be read-only");
    assert!(receiver.try_recv().is_err());
}

#[test]
fn unchanged_catalogue_ignores_order_and_does_not_need_the_writer() {
    let (mut store,device,dir)=fixture();
    let mut snapshot=result(ID);
    let other="7A70B21A-2F9D-4F66-81C4-6D21355758D7";
    let mut row=snapshot["backups"][0].clone();
    row["idfv"]=json!(other); row["backup_id"]=json!("snapshot:2");
    snapshot["backups"].as_array_mut().unwrap().push(row);
    assert!(store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap().changed);
    snapshot["backups"].as_array_mut().unwrap().reverse();
    let writer=WorkspaceStore::open(&StorePaths::in_dir(dir.path().into())).unwrap();
    writer.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    store.db.busy_timeout(std::time::Duration::ZERO).unwrap();
    let before=store.db.total_changes();
    let report=store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap();
    assert!(!report.changed);
    assert_eq!(report.linked,2);
    assert_eq!(store.db.total_changes(),before);
    writer.db.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn changed_catalogue_updates_only_the_changed_association() {
    use crate::events::*;
    let (mut store,device,dir)=fixture();
    let mut snapshot=result(ID);
    let other="7A70B21A-2F9D-4F66-81C4-6D21355758D7";
    let mut row=snapshot["backups"][0].clone();
    row["idfv"]=json!(other);row["backup_id"]=json!("snapshot:2");
    snapshot["backups"].as_array_mut().unwrap().push(row);
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap();
    let rowid:i64=store.db.query_row("SELECT rowid FROM app_backups WHERE app_id=?1",[other],|r|r.get(0)).unwrap();
    let receiver=workspace_bus(&StorePaths::in_dir(dir.path().into())).unwrap().subscribe::<WorkspaceChanged>();
    snapshot["backups"][0]["display_name"]=json!("Renamed phone backup");
    let report=store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap();
    assert!(report.changed);assert_eq!(report.created,0);
    let after:i64=store.db.query_row("SELECT rowid FROM app_backups WHERE app_id=?1",[other],|r|r.get(0)).unwrap();
    assert_eq!(rowid,after,"unchanged row must not be deleted/reinserted");
    let event=receiver.try_recv().unwrap();
    assert!(event.changes.iter().all(|change|change.app_id.as_deref()==Some(ID)));
    assert!(!store.sync_backups(device.id,"lt.manodrabuziai.fr",&snapshot).unwrap().changed);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn backup_date_sets_creation_time_and_sync_stays_stable() {
    let (mut store,device,_dir)=fixture();let id=AppId::from_idfv(ID).unwrap();
    let mut data=result(ID);data["backups"][0]["date"]=json!("2020-01-02T00:00:00Z");
    let mut earlier=data["backups"][0].clone();earlier["backup_id"]=json!("snapshot:earlier");earlier["date"]=json!("2020-01-01T02:00:00.123+02:00");data["backups"].as_array_mut().unwrap().push(earlier);
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&data).unwrap();
    let app=store.load(&id).unwrap();assert_eq!(app.created_at,1577836800);assert!(app.updated_at>app.created_at);
    let changes=store.db.total_changes();
    data["backups"].as_array_mut().unwrap().reverse();
    assert!(!store.sync_backups(device.id,"lt.manodrabuziai.fr",&data).unwrap().changed);
    assert_eq!(store.db.total_changes(),changes);
    data["backups"][0]["date"]=json!("2021-01-01T00:00:00Z");
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&data).unwrap();
    assert_eq!(store.load(&id).unwrap().created_at,1577836800);
}
#[test]
fn backup_date_missing_or_invalid_uses_sync_time() {
    for value in [json!(null),json!("bad-date"),json!("2020-99-99T00:00:00Z")] {
        let (mut store,device,_dir)=fixture();let mut data=result(ID);data["backups"][0]["date"]=value;
        store.sync_backups(device.id,"lt.manodrabuziai.fr",&data).unwrap();
        let app=store.load(&AppId::from_idfv(ID).unwrap()).unwrap();assert_eq!(app.created_at,app.updated_at);
    }
}
#[test]
fn backup_date_upgrade_backfills_local_metadata_without_reimport() {
    let (mut store,device,dir)=fixture();let id=AppId::from_idfv(ID).unwrap();let mut data=result(ID);data["backups"][0]["date"]=json!("2020-01-01T00:00:00Z");
    store.sync_backups(device.id,"lt.manodrabuziai.fr",&data).unwrap();
    store.db.execute("UPDATE app_instances SET created_at=999 WHERE id=?1",[ID]).unwrap();
    let updated=store.load(&id).unwrap().updated_at;
    store.db.pragma_update(None,"user_version",16).unwrap();drop(store);
    let paths=StorePaths::in_dir(dir.path().into());let mut store=WorkspaceStore::open(&paths).unwrap();
    assert_eq!(store.load(&id).unwrap().created_at,1577836800);assert_eq!(store.load(&id).unwrap().updated_at,updated);
    assert!(!store.sync_backups(device.id,"lt.manodrabuziai.fr",&data).unwrap().changed);
    assert_eq!(store.db.query_row("PRAGMA user_version",[],|r|r.get::<_,i64>(0)).unwrap(),18);
}


#[test]
fn access_expiry_admission_uses_known_timestamp_or_jwt_without_guessing_unknown_expiry() {
    let mut auth=AppAuth {access_token:"opaque".into(),expires_at:Some(100),..Default::default()};
    assert!(!auth.access_token_expired_at(99));assert!(auth.access_token_expired_at(100));
    auth.expires_at=None;assert!(!auth.access_token_expired_at(200));
    auth.access_token="x.eyJleHAiOjEwMH0.x".into();assert!(auth.access_token_expired_at(100));
}
