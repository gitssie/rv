//! Explicit GUI actions synchronize phone-owned credentials before business HTTP.
//! Scheduled jobs retain their existing cached-token and refresh policy.
use rv_core::{
    StorePaths,
    workspace::{AppId, WorkspaceStore},
};
use std::time::Duration;

pub(crate) async fn before_action(paths: &StorePaths, id: &AppId) -> Result<(), String> {
    let store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    if store.load(id).map_err(|e| e.to_string())?.archived {
        return Err("账号已归档".into());
    }
    let source = store.token_source(id).map_err(|e| e.to_string())?;
    let pending = store
        .sync_phone_token_for_action(id)
        .map_err(|e| e.to_string())?;
    drop(store);
    let Some(pending) = pending else {
        return Ok(());
    };
    tokio::time::timeout(Duration::from_secs(20), pending.recv())
        .await
        .map_err(|_| "同步手机 Token 超时，未发送业务请求".to_owned())?
        .map_err(|_| "来源手机未连接，未发送业务请求".to_owned())??;
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    if store.token_source(id).map_err(|e| e.to_string())? != source {
        return Err("Token 来源已改变，请重新操作；未发送业务请求".into());
    }
    let auth = store
        .request_auth(id)
        .map_err(|e| e.to_string())?
        .ok_or("手机未提供有效 Token")?;
    if auth.access_token_rejected() || auth.access_token_expired_at(chrono::Utc::now().timestamp())
    {
        return Err("手机 Token 已过期或失效，请在手机更新后重试；未发送业务请求".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::{
        AddressBook, Connection,
        events::{PhoneTokenRequested, workspace_bus},
        workspace::{AppAuth, PhoneAccessToken, TokenSource},
    };

    fn fixture() -> (
        tempfile::TempDir,
        StorePaths,
        WorkspaceStore,
        AppId,
        rv_core::ConnectionId,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let mut book = AddressBook::load(paths.clone()).unwrap();
        let device = Connection::new("fixture", "127.0.0.1", 5900);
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
                    expires_at: Some(2000000000),
                    refresh_token: Some("keep-refresh".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        (dir, paths, store, id, device.id)
    }

    #[tokio::test]
    async fn action_waits_for_phone_commit_even_when_old_cache_has_not_expired() {
        let (_dir, paths, mut store, id, device) = fixture();
        store
            .set_token_source(&id, TokenSource::Phone(Some(device)))
            .unwrap();
        let requests = workspace_bus(&paths)
            .unwrap()
            .subscribe::<PhoneTokenRequested>();
        let (p, i) = (paths.clone(), id.clone());
        let action = tokio::spawn(async move { before_action(&p, &i).await });
        let request = requests.recv().await.unwrap();
        assert!(!request.manual);
        assert!(request.reply.is_some());
        assert!(!action.is_finished());
        assert_eq!(store.auth(&id).unwrap().unwrap().access_token, "old");
        store
            .accept_phone_token(
                device,
                &PhoneAccessToken {
                    bundle_id: "lt.manodrabuziai.fr".into(),
                    idfv: id.as_str().into(),
                    access_token: "fresh".into(),
                    expires_at: Some(2000000000),
                    headers: Default::default(),
                },
            )
            .unwrap();
        request.reply.as_ref().unwrap().try_send(Ok(())).unwrap();
        action.await.unwrap().unwrap();
        let saved = store.auth(&id).unwrap().unwrap();
        assert_eq!(saved.access_token, "fresh");
        assert_eq!(saved.refresh_token.as_deref(), Some("keep-refresh"));
        assert!(store.tasks(&id).unwrap().is_empty());
    }

    #[tokio::test]
    async fn phone_read_failure_never_falls_back_to_old_cache() {
        let (_dir, paths, mut store, id, device) = fixture();
        store
            .set_token_source(&id, TokenSource::Phone(Some(device)))
            .unwrap();
        let requests = workspace_bus(&paths)
            .unwrap()
            .subscribe::<PhoneTokenRequested>();
        let (p, i) = (paths.clone(), id.clone());
        let action = tokio::spawn(async move { before_action(&p, &i).await });
        let request = requests.recv().await.unwrap();
        request
            .reply
            .as_ref()
            .unwrap()
            .try_send(Err("phone unavailable fixture".into()))
            .unwrap();
        assert_eq!(
            action.await.unwrap().unwrap_err(),
            "phone unavailable fixture"
        );
        assert_eq!(store.auth(&id).unwrap().unwrap().access_token, "old");
    }

    #[tokio::test]
    async fn missing_phone_controller_fails_promptly() {
        let (_dir, paths, mut store, id, device) = fixture();
        store
            .set_token_source(&id, TokenSource::Phone(Some(device)))
            .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(1), before_action(&paths, &id))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.contains("未连接"));
    }

    #[tokio::test]
    async fn rv_source_does_not_request_the_phone() {
        let (_dir, paths, _store, id, _device) = fixture();
        let requests = workspace_bus(&paths)
            .unwrap()
            .subscribe::<PhoneTokenRequested>();
        before_action(&paths, &id).await.unwrap();
        assert!(requests.try_recv().is_err());
    }

    #[tokio::test]
    async fn source_change_while_waiting_cancels_the_old_action() {
        let (_dir, paths, mut store, id, device) = fixture();
        store
            .set_token_source(&id, TokenSource::Phone(Some(device)))
            .unwrap();
        let requests = workspace_bus(&paths)
            .unwrap()
            .subscribe::<PhoneTokenRequested>();
        let (p, i) = (paths.clone(), id.clone());
        let action = tokio::spawn(async move { before_action(&p, &i).await });
        let request = requests.recv().await.unwrap();
        store.set_token_source(&id, TokenSource::Rv).unwrap();
        request.reply.as_ref().unwrap().try_send(Ok(())).unwrap();
        assert!(action.await.unwrap().unwrap_err().contains("来源已改变"));
    }
    #[tokio::test]
    async fn one_prepared_operation_reuses_phone_commit_for_followup_requests() {
        let (_dir, paths, mut store, id, device) = fixture();
        store
            .set_token_source(&id, TokenSource::Phone(Some(device)))
            .unwrap();
        let requests = workspace_bus(&paths)
            .unwrap()
            .subscribe::<PhoneTokenRequested>();
        let (p, i) = (paths.clone(), id.clone());
        let prepare = tokio::spawn(async move {
            crate::OfflineRunner::new(None)
                .unwrap()
                .prepare_interactive(&p, &i)
                .await
        });
        let request = requests.recv().await.unwrap();
        store
            .accept_phone_token(
                device,
                &PhoneAccessToken {
                    bundle_id: "lt.manodrabuziai.fr".into(),
                    idfv: id.as_str().into(),
                    access_token: "fresh".into(),
                    expires_at: Some(2000000000),
                    headers: Default::default(),
                },
            )
            .unwrap();
        request.reply.as_ref().unwrap().try_send(Ok(())).unwrap();
        let runner = prepare.await.unwrap().unwrap();
        for _ in 0..3 {
            tokio::time::timeout(
                Duration::from_secs(1),
                runner.admit_operation(&paths, &id, true),
            )
            .await
            .unwrap()
            .unwrap();
        }
        assert!(
            requests.try_recv().is_err(),
            "follow-ups use the admitted token without rereading the phone"
        );
        let auth = store.request_auth(&id).unwrap().unwrap();
        store.set_token_source(&id, TokenSource::Rv).unwrap();
        assert!(
            runner
                .admit_operation(&paths, &id, true)
                .await
                .unwrap_err()
                .contains("来源已改变")
        );
        let guarded = crate::OfflineRunner {
            credentials: Some((paths.clone(), id.clone())),
            ..runner
        };
        let request = guarded.client.get("http://127.0.0.1:9");
        let error = guarded
            .send_authenticated(request, &auth, false)
            .await
            .unwrap_err();
        assert!(
            error.contains("来源已改变"),
            "source changes must fail before any network request"
        );
    }

    #[tokio::test]
    async fn expired_phone_reply_is_an_error_and_never_uses_the_saved_refresh_token() {
        let (_dir, paths, mut store, id, device) = fixture();
        store
            .set_token_source(&id, TokenSource::Phone(Some(device)))
            .unwrap();
        let requests = workspace_bus(&paths)
            .unwrap()
            .subscribe::<PhoneTokenRequested>();
        let (p, i) = (paths.clone(), id.clone());
        let action =
            tokio::spawn(async move { crate::auth_gate::admit(&p, &i, true).await.map(|_| ()) });
        let request = requests.recv().await.unwrap();
        store
            .accept_phone_token(
                device,
                &PhoneAccessToken {
                    bundle_id: "lt.manodrabuziai.fr".into(),
                    idfv: id.as_str().into(),
                    access_token: "expired-phone".into(),
                    expires_at: Some(1),
                    headers: Default::default(),
                },
            )
            .unwrap();
        request.reply.as_ref().unwrap().try_send(Ok(())).unwrap();
        assert!(
            action
                .await
                .unwrap()
                .unwrap_err()
                .contains("手机 Token 已过期")
        );
        assert_eq!(
            store.auth(&id).unwrap().unwrap().refresh_token.as_deref(),
            Some("keep-refresh")
        );
        assert!(store.tasks(&id).unwrap().is_empty());
    }
}
