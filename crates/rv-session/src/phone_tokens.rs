//! Live mobile credentials use the existing authenticated HTTP/2 controller.
use crate::phone_http::PhoneHttpClient;
use rv_core::{ConnectionId, StorePaths, events::*, workspace::*};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Default)]
struct PendingRead {
    manual: bool,
    replies: Vec<PhoneTokenReply>,
}
impl PendingRead {
    fn merge(&mut self, request: &PhoneTokenRequested) {
        self.manual |= request.manual;
        if let Some(reply) = &request.reply {
            self.replies.push(reply.clone());
        }
    }
}

pub(crate) async fn run(paths: StorePaths, device: ConnectionId, client: PhoneHttpClient) {
    let Ok(bus) = workspace_bus(&paths) else {
        return;
    };
    let requests = bus.subscribe::<PhoneTokenRequested>();
    let mut attempts = HashMap::<String, Instant>::new();
    let mut pending = HashMap::<String, PendingRead>::new();
    loop {
        if pending.is_empty() {
            let Ok(request) = requests.recv().await else {
                return;
            };
            if request.device_id != device {
                continue;
            }
            pending
                .entry(request.app_id.clone())
                .or_default()
                .merge(&request);
        }
        while let Ok(request) = requests.try_recv() {
            if request.device_id != device {
                continue;
            }
            pending
                .entry(request.app_id.clone())
                .or_default()
                .merge(&request);
        }
        let id = pending.keys().next().unwrap().clone();
        let mut requested = pending.remove(&id).unwrap();
        let result = async {
            let store = WorkspaceStore::open(&paths).map_err(|e| e.to_string())?;
            let app_id = AppId::from_idfv(&id).map_err(|e| e.to_string())?;
            // The bus is shared by devices. Only the source phone may read or reply.
            if store.token_source(&app_id).map_err(|e| e.to_string())?
                != TokenSource::Phone(Some(device))
            {
                return Ok(None);
            }
            let app = store.load(&app_id).map_err(|e| e.to_string())?;
            if app.archived {
                return Err("账号已归档".into());
            }
            if !requested.manual
                && requested.replies.is_empty()
                && attempts
                    .get(&id)
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
            {
                return Ok(None);
            }
            drop(store);
            attempts.insert(id.clone(), Instant::now());
            // One requested shop, one live active-environment read. Never scan backups.
            read_and_save(&paths, device, &client, &app).await?;
            Ok::<_, String>(Some(()))
        }
        .await;
        if matches!(result, Ok(None)) {
            continue;
        }
        let result = result.map(|_| ());
        // Concurrent requests for this shop share the verified, committed result.
        while let Ok(request) = requests.try_recv() {
            if request.device_id != device {
                continue;
            }
            if request.app_id == id {
                requested.merge(&request);
            } else {
                pending
                    .entry(request.app_id.clone())
                    .or_default()
                    .merge(&request);
            }
        }
        if let Err(error) = &result {
            tracing::debug!(app_id=%id,device_id=%device,%error,"Phone access token unavailable");
        }
        for reply in requested.replies {
            let _ = reply.try_send(result.clone());
        }
        bus.post(PhoneTokenResult {
            app_id: id,
            manual: requested.manual,
            result,
        });
    }
}

async fn read_and_save(
    paths: &StorePaths,
    device: ConnectionId,
    client: &PhoneHttpClient,
    app: &AppInstance,
) -> Result<(), String> {
    let (status, value) = client
        .json(
            "/api/apps/access-token",
            &serde_json::json!({"bundle_id":app.bundle_id}),
        )
        .await
        .map_err(|error| {
            format!(
                "读取手机 Token 失败：{}",
                error.replace("；结果可能未知", "")
            )
        })?;
    if status == 404 {
        return Err("手机尚未支持实时 Token 获取，请更新 TrollVNC".into());
    }
    if status != 200 || value.get("error").is_some() {
        let code = value["error"]
            .as_str()
            .unwrap_or("request_failed")
            .chars()
            .take(64)
            .collect::<String>();
        let message = value["message"]
            .as_str()
            .unwrap_or("手机 Token 读取失败")
            .chars()
            .take(512)
            .collect::<String>();
        return Err(format!(
            "读取手机 Token 失败（HTTP {status}，{code}）：{message}"
        ));
    }
    let token: PhoneAccessToken =
        serde_json::from_value(value).map_err(|_| "手机 Token 响应不完整")?;
    if token.bundle_id != app.bundle_id
        || AppId::from_idfv(&token.idfv).map_err(|e| e.to_string())? != app.id
    {
        return Err("该店铺不是手机当前 active 环境，无法同步 Token".into());
    }
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .accept_phone_token(device, &token)
        .map_err(|e| e.to_string())?;
    if store
        .auth(&app.id)
        .map_err(|e| e.to_string())?
        .is_some_and(|auth| auth.access_token_rejected())
    {
        return Err("手机当前 Token 仍已失效，请在手机更新后重试".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
