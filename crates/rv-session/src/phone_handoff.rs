//! Freeze RV work, sequentially publish state/manifest, then verify both by readback.
use crate::{AppCommand, phone_http::PhoneHttpClient};
use base64::{Engine, engine::general_purpose::STANDARD};
use rv_core::{StoreError, StorePaths, workspace::*};
use serde_json::json;

pub(crate) struct HandoffOperation {
    pub command: AppCommand,
    pub result: tokio::sync::oneshot::Receiver<Result<(), String>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for HandoffOperation {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl HandoffOperation {
    pub fn start(client: PhoneHttpClient, command: AppCommand) -> Self {
        let (sender, result) = tokio::sync::oneshot::channel();
        let input = command.clone();
        let task = tokio::spawn(async move {
            let _ = sender.send(execute(&client, &input).await);
        });
        Self {
            command,
            result,
            task,
        }
    }
}

fn phone_service_failure(label: &str, status: u16, response: &serde_json::Value) -> String {
    let detail = crate::functions::service_error_message(response);
    let unknown =
        crate::functions::uncertain_result(32, response) || response["outcome_unknown"] == true;
    let suffix = if unknown {
        "，原操作结果未知，请先查询确认，勿自动重试"
    } else {
        ""
    };
    format!("{label}失败（HTTP {status}）：{detail}{suffix}")
}

async fn app_state_result(
    client: &PhoneHttpClient,
    bundle: &str,
    method: &str,
) -> Result<serde_json::Value, String> {
    app_state_request(client, method, &json!({"bundle_id":bundle})).await
}

async fn app_state_request(
    client: &PhoneHttpClient,
    method: &str,
    params: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let (label, timeout) = match method {
        "stop" => ("关闭手机 App", 15),
        "list" => ("读取手机备份目录", 30),
        "claim" => ("申请 RV 归属", 30),
        "release" => ("归还手机归属", 30),
        "ownership" => ("查询备份归属", 30),
        _ => return Err("不支持的手机交接操作".into()),
    };
    let api = client.api();
    let service = api.app_state().operations();
    let record = service
        .invoke(method, params)
        .await
        .map_err(|error| match error {
            zxtouch::Error::Rejected { status, body } => {
                phone_service_failure(label, status, &body)
            }
            other => format!("{label}失败：{other}"),
        })?;
    let record = service
        .wait(record, std::time::Duration::from_secs(timeout))
        .await
        .map_err(|error| match error {
            zxtouch::Error::Operation { record } => phone_service_failure(label, 200, &record),
            other => format!("{label}失败：{other}"),
        })?;
    record
        .get("result")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| format!("{label}缺少结果"))
}

async fn change_ownership(
    client: &PhoneHttpClient,
    bundle: &str,
    backup: &str,
    claim: bool,
) -> Result<(), String> {
    let method = if claim { "claim" } else { "release" };
    let result = app_state_request(
        client,
        method,
        &json!({"bundle_id":bundle,"backup_id":backup}),
    )
    .await?;
    let expected = if claim { "rv" } else { "phone" };
    if result["owner"] != expected {
        return Err("手机归属变更未确认".into());
    }
    Ok(())
}

/// A stop ACK alone is insufficient: native completion must confirm that both
/// the main app and its extensions have exited.
async fn stop_phone_app(client: &PhoneHttpClient, bundle: &str) -> Result<(), String> {
    let result = app_state_result(client, bundle, "stop").await?;
    if result["bundle_id"] == bundle
        && result["running"] == false
        && result["main_running"] == false
        && result["extension_process_count"] == 0
    {
        Ok(())
    } else {
        Err("手机 App 进程尚未确认退出，未回写备份".into())
    }
}

/// Catalog current_idfv is read directly from Shadow preferences by the phone;
/// active detection never reads or depends on access/refresh tokens.
async fn current_backup_identity(
    client: &PhoneHttpClient,
    bundle: &str,
) -> Result<Option<AppId>, String> {
    let catalog = app_state_result(client, bundle, "list").await?;
    if catalog["bundle_id"] != bundle || !catalog["backups"].is_array() {
        return Err("手机备份目录与所选 App 不匹配，未交接给 RV".into());
    }
    let value = catalog
        .get("current_idfv")
        .ok_or("手机服务尚未提供独立的 active 查询，请更新 TrollVNC 至 4.0-16 或以上")?;
    if value.is_null() {
        return Ok(None);
    }
    AppId::from_idfv(value.as_str().unwrap_or(""))
        .map(Some)
        .map_err(|_| "手机当前环境 IDFV 无效，未交接给 RV".into())
}
async fn require_inactive_backup(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
) -> Result<(), String> {
    if current_backup_identity(client, bundle).await?.as_ref() == Some(id) {
        return Err("该备份仍是手机当前 active 环境。请先在 Shadow 保存最新备份并切换到其他环境，再回来交给 RV".into());
    }
    Ok(())
}

fn pending_flag(value: &serde_json::Value) -> Result<bool, String> {
    match value {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(value) => Ok(*value),
        serde_json::Value::Number(value) if value.as_u64() == Some(0) => Ok(false),
        serde_json::Value::Number(value) if value.as_u64() == Some(1) => Ok(true),
        _ => Err("手机目录的恢复状态标记无效，未确认交接".into()),
    }
}

const HANDOFF_RECHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);
const HANDOFF_RECHECK_ATTEMPTS: usize = 3;

/// Native completion and preference visibility are separate phases. Check at
/// 3s, 6s and 9s after native success; never replay the native mutation.
async fn recheck_handoff_identity(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    expect_active: bool,
) -> Result<(), String> {
    let mut reason = String::new();
    for _ in 0..HANDOFF_RECHECK_ATTEMPTS {
        tokio::time::sleep(HANDOFF_RECHECK_INTERVAL).await;
        let catalog = app_state_result(client, bundle, "list").await?;
        if catalog["bundle_id"] != bundle {
            return Err("手机目录 Bundle 与交接目标不匹配".into());
        }
        let backups = catalog["backups"]
            .as_array()
            .ok_or("手机目录缺少备份列表，未确认交接")?;
        let current = match catalog.get("current_idfv") {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(value)) => {
                Some(AppId::from_idfv(value).map_err(|_| "手机目录的当前 IDFV 无效，未确认交接")?)
            }
            _ => return Err("手机目录缺少独立的当前 IDFV，未确认交接".into()),
        };
        let mut pending = pending_flag(&catalog["restore_pending"])?;
        for backup in backups {
            if !backup.is_object() {
                return Err("手机目录的备份条目格式无效，未确认交接".into());
            }
            pending |= pending_flag(&backup["restorePending"])?
                | pending_flag(&backup["finalizationPending"])?;
        }
        let target_active = current.as_ref() == Some(id);
        if target_active == expect_active && !pending {
            return Ok(());
        }
        reason = if pending {
            "手机目录仍有未完成的恢复或最终校验".into()
        } else if expect_active {
            format!(
                "当前 IDFV 为 {}，尚未变为目标 {}",
                current.as_ref().map(AppId::as_str).unwrap_or("空"),
                id.as_str()
            )
        } else {
            "目标 IDFV 仍是手机当前 active 环境".into()
        };
    }
    Err(format!(
        "交接状态复检失败（每隔{}秒，已检查{}次）：{reason}；未重复执行原操作",
        HANDOFF_RECHECK_INTERVAL.as_secs(),
        HANDOFF_RECHECK_ATTEMPTS
    ))
}

/// Explicit active-to-RV preparation. Shadow owns backup + verified reset as a
/// single native operation; no independent cleanup/save sequence is composed.
async fn prepare_rv_takeover_backup(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    reset_active: bool,
) -> Result<(), String> {
    let catalog = app_state_result(client, bundle, "list").await?;
    if catalog["bundle_id"] != bundle || !catalog["backups"].is_array() {
        return Err("手机备份目录身份无效，未交接给 RV".into());
    }
    let mut pending = pending_flag(&catalog["restore_pending"])?;
    for item in catalog["backups"].as_array().unwrap() {
        if !item.is_object() {
            return Err("手机备份目录条目无效，未交接给 RV".into());
        }
        pending |= pending_flag(&item["restorePending"])?
            | pending_flag(&item["resetPending"])?
            | pending_flag(&item["finalizationPending"])?;
    }
    if pending {
        return Err("请先完成手机上的待恢复操作，未开始备份重置".into());
    }
    let current = match catalog.get("current_idfv") {
        Some(serde_json::Value::Null) => return Ok(()),
        Some(serde_json::Value::String(value)) => {
            AppId::from_idfv(value).map_err(|_| "手机当前 IDFV 无效，未交接给 RV")?
        }
        _ => return Err("手机服务缺少独立 active 查询，请更新手机服务".into()),
    };
    if current != *id {
        return Ok(());
    }
    if !reset_active {
        return Err("该备份仍是手机当前 active 环境，未开始接管".into());
    }
    // Operation IDs only track this invocation. A later user retry starts with
    // the existing catalogue checks, never a persisted, expiring result ID.
    let api = client.api();
    let service = api.app_state().operations();
    let record = service
        .invoke(
            "backup_and_reset",
            &json!({"bundle_id":bundle,"idfv":id.as_str()}),
        )
        .await
        .map_err(|error| {
            format!(
                "备份重置未确认：{}；未自动重试，下次重试将重新检查手机状态",
                reset_failure(&error)
            )
        })?;
    if record["method"] != "backup_and_reset" {
        return Err("原操作不是备份重置，未交接给 RV".into());
    }
    let record = service
        .wait(record, std::time::Duration::from_secs(300))
        .await
        .map_err(|error| {
            format!(
                "备份重置未确认：{}；未自动重试，下次重试将重新检查手机状态",
                reset_failure(&error)
            )
        })?;
    let result = &record["result"];
    let previous = result["previous_idfv"]
        .as_str()
        .and_then(|value| AppId::from_idfv(value).ok());
    let current = result["current_idfv"]
        .as_str()
        .and_then(|value| AppId::from_idfv(value).ok());
    if result["bundle_id"] != bundle
        || previous.as_ref() != Some(id)
        || current.as_ref().is_none_or(|current| current == id)
        || result["backup_id"] != format!("snapshot:{}", id.as_str())
        || result["reset"] != true
        || result["verified"] != true
    {
        return Err("手机未确认目标备份已保存且重置完成，未申请 RV 归属".into());
    }
    recheck_handoff_identity(client, id, bundle, false).await
}

async fn takeover_state(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    backup: &str,
) -> Result<ShadowAppState, String> {
    require_inactive_backup(client, id, bundle).await?;
    change_ownership(client, bundle, backup, true).await?;
    // A failed download/local commit keeps the RV claim for explicit recovery.
    let state = crate::app_profile::read_shadow_state_as_rv(client, id, bundle, backup).await?;
    require_inactive_backup(client, id, bundle).await?;
    Ok(state)
}

async fn upload(
    client: &PhoneHttpClient,
    bundle: &str,
    backup: &str,
    operation: &str,
    part: &str,
    data_sha: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let sha = state_sha256(bytes);
    let mut offset = 0;
    for chunk in bytes.chunks(192 * 1024) {
        let response = client.api().app_state().upload(&json!({
            "bundle_id":bundle,"backup_id":backup,"requester":"rv","transfer_id":operation.to_ascii_uppercase(),
            "part":part,"offset":offset,"total":bytes.len(),"sha256":sha,"data_sha256":data_sha,"data":STANDARD.encode(chunk),
        })).await.map_err(|error| match error {
            zxtouch::Error::Rejected { status, body } => phone_service_failure("备份回写", status, &body),
            other => format!("备份回写未确认：{other}"),
        })?;
        offset += chunk.len();
        if response["ok"] != true
            || response["received"].as_u64() != Some(offset as u64)
            || response["complete"].as_bool() != Some(offset == bytes.len())
        {
            tracing::error!(part, "Phone backup write rejected");
            return Err(phone_service_failure(
                &format!("备份 {part} 回写未确认"),
                200,
                &response,
            ));
        }
    }
    Ok(())
}

pub async fn write_shadow_backup(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    operation: &str,
    state: &ShadowAppState,
) -> Result<(), String> {
    write_parts(
        client,
        id,
        bundle,
        operation,
        state.manifest(),
        state.archive(),
    )
    .await
}
async fn write_parts(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    operation: &str,
    local_manifest: &[u8],
    local_archive: &[u8],
) -> Result<(), String> {
    if !crate::valid_bundle_id(bundle) {
        return Err("交接 App 身份无效".into());
    }
    stop_phone_app(client, bundle).await?;
    write_stopped_parts(client, id, bundle, operation, local_manifest, local_archive).await?;
    change_ownership(client, bundle, &format!("snapshot:{}", id.as_str()), false).await
}
async fn write_stopped_parts(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    operation: &str,
    local_manifest: &[u8],
    local_archive: &[u8],
) -> Result<(), String> {
    let backup = format!("snapshot:{}", id.as_str());
    let expected = plist::Value::from_reader(std::io::Cursor::new(local_manifest))
        .map_err(|_| "本地备份清单无效")?;
    let expected_fields = expected.as_dictionary().ok_or("本地备份清单无效")?;
    if expected_fields
        .get("format")
        .and_then(plist::Value::as_string)
        != Some("ShadowAppState2")
        || expected_fields
            .get("bundleID")
            .and_then(plist::Value::as_string)
            != Some(bundle)
        || expected_fields
            .get("idfv")
            .and_then(plist::Value::as_string)
            != Some(id.as_str())
    {
        return Err("本地 state 与交接目标身份不匹配，未回写".into());
    }
    let original = crate::app_profile::download(
        client,
        json!({"bundle_id":bundle,"backup_id":backup,"part":"manifest"}),
        MAX_MANIFEST_BYTES,
    )
    .await?;
    let original = plist::Value::from_reader(std::io::Cursor::new(original))
        .map_err(|_| "手机备份清单无效")?;
    let original = original.as_dictionary().ok_or("手机备份清单无效")?;
    if original.get("bundleID").and_then(plist::Value::as_string) != Some(bundle)
        || original.get("idfv").and_then(plist::Value::as_string) != Some(id.as_str())
    {
        return Err("手机备份 Bundle ID 或 IDFV 与交接目标不匹配，未回写 state".into());
    }
    // Update state against the phone's current data snapshot, not RV's old copy.
    let data_sha = original
        .get("archiveInfo")
        .and_then(plist::Value::as_dictionary)
        .and_then(|info| info.get("sha256"))
        .and_then(plist::Value::as_string)
        .ok_or("手机备份数据哈希无效")?;
    let mut outgoing = original.clone();
    outgoing.insert(
        "stateArchiveInfo".into(),
        expected_fields
            .get("stateArchiveInfo")
            .ok_or("本地备份缺少 state 信息")?
            .clone(),
    );
    let mut outgoing_manifest = Vec::new();
    plist::Value::Dictionary(outgoing)
        .to_writer_binary(&mut outgoing_manifest)
        .map_err(|_| "生成回写清单失败")?;
    upload(
        client,
        bundle,
        &backup,
        operation,
        "state",
        data_sha,
        local_archive,
    )
    .await?;
    upload(
        client,
        bundle,
        &backup,
        operation,
        "manifest",
        data_sha,
        &outgoing_manifest,
    )
    .await?;
    let manifest = crate::app_profile::download(
        client,
        json!({"bundle_id":bundle,"backup_id":backup,"part":"manifest"}),
        MAX_MANIFEST_BYTES,
    )
    .await?;
    if manifest != outgoing_manifest {
        return Err("手机备份清单读回不一致，交接尚未完成".into());
    }
    let archive = crate::app_profile::download(client, json!({"bundle_id":bundle,"backup_id":backup,"part":"state","state_sha256":state_sha256(local_archive)}), MAX_STATE_BYTES).await?;
    if archive.len() != local_archive.len() || state_sha256(&archive) != state_sha256(local_archive)
    {
        return Err("手机 state 读回哈希或大小不一致，交接尚未完成".into());
    }
    Ok(())
}
async fn confirm_released_state(
    client: &PhoneHttpClient,
    bundle: &str,
    backup: &str,
    expected: &[u8],
) -> Result<(), String> {
    let bytes = crate::app_profile::download(
        client,
        json!({"bundle_id":bundle,"backup_id":backup,
        "part":"state","state_sha256":state_sha256(expected)}),
        MAX_STATE_BYTES,
    )
    .await?;
    if bytes != expected {
        return Err("已归还手机的 state 与待交接内容不同，未重复上传".into());
    }
    Ok(())
}

async fn publish_or_confirm_handoff(
    client: &PhoneHttpClient,
    app_id: &AppId,
    bundle: &str,
    backup: &str,
    operation_id: &str,
    manifest: &[u8],
    archive: &[u8],
) -> Result<(), String> {
    let ownership = app_state_request(
        client,
        "ownership",
        &json!({"bundle_id":bundle,"backup_id":backup}),
    )
    .await?;
    match ownership["owner"].as_str() {
        Some("rv") => {
            stop_phone_app(client, bundle).await?;
            write_stopped_parts(client, app_id, bundle, operation_id, manifest, archive).await?;
            change_ownership(client, bundle, backup, false).await?;
        }
        Some("phone") => {
            // A lost release acknowledgement/local commit may leave ToPhone locally.
            // Confirm the published bytes; do not replay the upload or claim ownership.
            confirm_released_state(client, bundle, backup, archive).await?;
        }
        _ => return Err("手机备份归属无效，未交接".into()),
    }
    Ok(())
}

/// The ordinary Shadow restore saves the other active environment under its own
/// IDFV. Never let that backup overwrite the just-published target state.
async fn check_phone_activation(
    client: &PhoneHttpClient,
    id: &AppId,
    bundle: &str,
    discard_unbacked: bool,
) -> Result<bool, String> {
    let catalog = app_state_result(client, bundle, "list").await?;
    let backups = catalog["backups"]
        .as_array()
        .ok_or("手机目录缺少恢复状态，未自动恢复")?;
    if catalog["bundle_id"] != bundle {
        return Err("手机目录身份不匹配，未自动恢复".into());
    }
    let mut pending = pending_flag(&catalog["restore_pending"])?;
    for backup in backups {
        if !backup.is_object() {
            return Err("手机目录的备份条目无效，未开始新的恢复".into());
        }
        pending |= pending_flag(&backup["restorePending"])?
            | pending_flag(&backup["finalizationPending"])?;
    }
    if pending {
        return Err("手机有未完成的恢复，请继续原目标恢复，不要备份残缺现场".into());
    }
    match catalog.get("current_idfv") {
        Some(serde_json::Value::Null) => Ok(!discard_unbacked),
        Some(serde_json::Value::String(current)) => {
            let current =
                AppId::from_idfv(current).map_err(|_| "手机当前 IDFV 无效，未自动恢复")?;
            if current == *id {
                Err("目标已经是 active，不能用旧手机状态覆盖最新备份；请取消勾选恢复为当前环境，仅交回备份后在 Shadow 处理".into())
            } else if discard_unbacked
                && backups.iter().any(|item| {
                    item["idfv"]
                        .as_str()
                        .and_then(|value| AppId::from_idfv(value).ok())
                        .as_ref()
                        == Some(&current)
                        || item["backup_id"].as_str()
                            == Some(format!("snapshot:{}", current.as_str()).as_str())
                })
            {
                // Existing current snapshots must be updated before switching;
                // the discard option applies only to an unbacked environment.
                Ok(true)
            } else {
                Ok(!discard_unbacked)
            }
        }
        _ => Err("手机服务缺少独立 active 身份，请更新手机服务或取消勾选恢复为当前环境".into()),
    }
}

fn reset_failure(error: &zxtouch::Error) -> String {
    match error {
        zxtouch::Error::Rejected { status, body } => {
            phone_service_failure("备份重置", *status, body)
        }
        zxtouch::Error::Operation { record } => phone_service_failure("备份重置", 200, record),
        zxtouch::Error::Observing { source, .. } => reset_failure(source),
        zxtouch::Error::Timeout { .. } => "等待备份重置结果超时".into(),
        other => other.to_string(),
    }
}

fn activation_failure(error: &zxtouch::Error) -> String {
    match error {
        zxtouch::Error::Rejected { status, body } => phone_service_failure("恢复", *status, body),
        zxtouch::Error::Operation { record } => phone_service_failure("恢复", 200, record),
        zxtouch::Error::Observing {
            operation_id,
            source,
        } => format!(
            "恢复操作 {operation_id} 查询失败：{}",
            activation_failure(source)
        ),
        other => other.to_string(),
    }
}

async fn activation_receipt(
    paths: &StorePaths,
    id: &AppId,
    operation: &str,
) -> Result<Option<Option<String>>, String> {
    let (paths, id, operation) = (paths.clone(), id.clone(), operation.to_owned());
    tokio::task::spawn_blocking(move || {
        WorkspaceStore::open(&paths)?.phone_handoff_activation(&id, &operation)
    })
    .await
    .map_err(|_| "读取恢复操作记录失败")?
    .map_err(|error| error.to_string())
}

fn restore_result_unavailable(error: &zxtouch::Error) -> bool {
    match error {
        zxtouch::Error::Observing { source, .. } => restore_result_unavailable(source),
        zxtouch::Error::Rejected { body, .. } => {
            body["error"]["code"] == "operation_unavailable"
                || crate::functions::service_error_code(body) == Some("operation_unavailable")
        }
        _ => false,
    }
}

/// This is reached only by a new explicit handoff attempt, never a polling retry.
/// The old result alone is insufficient: reconcile the phone's durable state first.
async fn resume_pending_phone_restore(
    client: &PhoneHttpClient,
    paths: &StorePaths,
    id: &AppId,
    bundle: &str,
    operation: &str,
    previous_native: &str,
) -> Result<Option<serde_json::Value>, String> {
    let catalog = app_state_result(client, bundle, "list").await?;
    if catalog["bundle_id"] != bundle {
        return Err("待恢复目录与目标 App 不匹配，未继续恢复".into());
    }
    let backups = catalog["backups"]
        .as_array()
        .ok_or("手机未返回待恢复目录，未继续恢复")?;
    let mut target_pending = false;
    let mut any_pending = pending_flag(&catalog["restore_pending"])?;
    for item in backups {
        if !item.is_object() {
            return Err("待恢复目录条目无效，未继续恢复".into());
        }
        let pending =
            pending_flag(&item["restorePending"])? | pending_flag(&item["finalizationPending"])?;
        any_pending |= pending;
        // restorePending is global and appears on every snapshot. Only
        // recoverySource identifies the source pinned by Shadow's pending file.
        if !pending_flag(&item["recoverySource"])? {
            continue;
        }
        if !pending && !pending_flag(&catalog["restore_pending"])? {
            return Err("手机恢复源与 pending 状态不一致，未继续恢复".into());
        }
        let target = item["backup_id"] == format!("snapshot:{}", id.as_str())
            && item["idfv"]
                .as_str()
                .and_then(|value| AppId::from_idfv(value).ok())
                .as_ref()
                == Some(id);
        if !target {
            return Err("手机待恢复的是其他环境，未继续本次交接".into());
        }
        if target_pending {
            return Err("手机待恢复目标重复，未继续恢复".into());
        }
        if pending_flag(&item["unavailable"])? {
            return Err("待恢复源备份不可用，未继续恢复".into());
        }
        target_pending = true;
    }
    if any_pending && !target_pending {
        return Err("手机存在 pending，但未明确提供本目标的 recoverySource，未继续恢复".into());
    }
    let (store_paths, app, handoff) = (paths.clone(), id.clone(), operation.to_owned());
    let expected_sha = tokio::task::spawn_blocking(move || {
        let store = WorkspaceStore::open(&store_paths)?;
        let state = store.execution(&app)?;
        if state.mode != ExecutionMode::ToPhone || state.operation_id != handoff {
            return Err(StoreError::Conflict);
        }
        state
            .state_sha256
            .ok_or_else(|| StoreError::Invalid("本次交接缺少冻结 state 校验值".into()))
    })
    .await
    .map_err(|_| "读取交接恢复版本失败")?
    .map_err(|error| error.to_string())?;
    let backup = format!("snapshot:{}", id.as_str());
    let ownership = app_state_request(
        client,
        "ownership",
        &json!({"bundle_id":bundle,"backup_id":backup}),
    )
    .await?;
    if ownership["owner"] != "phone" {
        return Err("待恢复备份已不属于手机，未继续恢复".into());
    }
    let bytes = crate::app_profile::download(
        client,
        json!({"bundle_id":bundle,"backup_id":backup,"part":"manifest"}),
        MAX_MANIFEST_BYTES,
    )
    .await?;
    let manifest =
        plist::Value::from_reader(std::io::Cursor::new(bytes)).map_err(|_| "待恢复备份清单无效")?;
    let fields = manifest.as_dictionary().ok_or("待恢复备份清单无效")?;
    if fields.get("format").and_then(plist::Value::as_string) != Some("ShadowAppState2")
        || fields.get("bundleID").and_then(plist::Value::as_string) != Some(bundle)
        || fields.get("idfv").and_then(plist::Value::as_string) != Some(id.as_str())
        || fields
            .get("stateArchiveInfo")
            .and_then(plist::Value::as_dictionary)
            .and_then(|info| info.get("sha256"))
            .and_then(plist::Value::as_string)
            != Some(expected_sha.as_str())
    {
        return Err("待恢复备份与本次交接版本不一致，未继续恢复或覆盖备份".into());
    }
    if !target_pending {
        // Shadow may already have finished after RV lost the result. Its identity
        // commit follows full native verification; do not restore it a second time.
        let current = catalog["current_idfv"]
            .as_str()
            .and_then(|value| AppId::from_idfv(value).ok());
        if current.as_ref() != Some(id) || any_pending {
            return Err(
                "旧恢复结果已过期，但手机没有本目标的待恢复记录；请核对 Shadow，未发送新恢复"
                    .into(),
            );
        }
        recheck_handoff_identity(client, id, bundle, true).await?;
        return Ok(None);
    }
    let (store_paths, app, handoff, old, sha) = (
        paths.clone(),
        id.clone(),
        operation.to_owned(),
        previous_native.to_owned(),
        expected_sha,
    );
    tokio::task::spawn_blocking(move || {
        WorkspaceStore::open(&store_paths)?
            .reserve_phone_handoff_restore_resume(&app, &handoff, &old, &sha)
    })
    .await
    .map_err(|_| "保存续接恢复记录失败")?
    .map_err(|error| error.to_string())?;
    let api = client.api();
    let record = api
        .app_state()
        .operations()
        .invoke(
            "restore",
            &json!({"bundle_id":bundle,"backup_id":backup,"save_current":false}),
        )
        .await
        .map_err(|error| format!("续接恢复未确认：{}；未自动重试", activation_failure(&error)))?;
    let native = record["operation_id"]
        .as_str()
        .ok_or("续接恢复缺少操作 ID，未重复发送")?
        .to_owned();
    let (store_paths, app, handoff) = (paths.clone(), id.clone(), operation.to_owned());
    tokio::task::spawn_blocking(move || {
        WorkspaceStore::open(&store_paths)?.record_phone_handoff_activation(&app, &handoff, &native)
    })
    .await
    .map_err(|_| "保存续接恢复操作 ID 失败")?
    .map_err(|error| error.to_string())?;
    Ok(Some(record))
}

async fn activate_phone_backup(
    client: &PhoneHttpClient,
    paths: &StorePaths,
    id: &AppId,
    bundle: &str,
    operation: &str,
    receipt: Option<Option<String>>,
    discard_unbacked: bool,
) -> Result<(), String> {
    let api = client.api();
    let service = api.app_state().operations();
    let record = if let Some(native) = receipt {
        let native = native
            .ok_or("恢复请求结果未知，不能重复发送；请在 Shadow 核对，或取消勾选仅完成备份交接")?;
        match service.result(&native).await {
            Ok(record)
                if record["status"] == "completed"
                    && record["method"] == "restore"
                    && record["error"].is_object()
                    && !crate::functions::uncertain_result(32, &record) =>
            {
                match resume_pending_phone_restore(client, paths, id, bundle, operation, &native)
                    .await?
                {
                    Some(record) => record,
                    None => return Ok(()),
                }
            }
            Ok(record) => record,
            Err(error) if restore_result_unavailable(&error) => {
                match resume_pending_phone_restore(client, paths, id, bundle, operation, &native)
                    .await?
                {
                    Some(record) => record,
                    None => return Ok(()),
                }
            }
            Err(error) => return Err(format!("{}；未重新发送恢复", activation_failure(&error))),
        }
    } else {
        let save_current = check_phone_activation(client, id, bundle, discard_unbacked).await?;
        let (store_paths, app, handoff) = (paths.clone(), id.clone(), operation.to_owned());
        tokio::task::spawn_blocking(move || {
            WorkspaceStore::open(&store_paths)?.reserve_phone_handoff_activation(&app, &handoff)
        })
        .await
        .map_err(|_| "保存恢复请求记录失败")?
        .map_err(|error| error.to_string())?;
        let record = service.invoke("restore", &json!({
            "bundle_id":bundle,"backup_id":format!("snapshot:{}",id.as_str()),"save_current":save_current,
        })).await.map_err(|error| format!("备份已交回手机，但{}；请核对手机，未自动重试", activation_failure(&error)))?;
        let native = record["operation_id"]
            .as_str()
            .ok_or("恢复缺少操作 ID，未重复发送")?
            .to_owned();
        let (store_paths, app, handoff) = (paths.clone(), id.clone(), operation.to_owned());
        tokio::task::spawn_blocking(move || {
            WorkspaceStore::open(&store_paths)?
                .record_phone_handoff_activation(&app, &handoff, &native)
        })
        .await
        .map_err(|_| "保存恢复操作 ID 失败，未重复发送")?
        .map_err(|error| error.to_string())?;
        record
    };
    if record["method"] != "restore" {
        return Err("原操作不是恢复操作，未确认 active".into());
    }
    let record = service
        .wait(record, std::time::Duration::from_secs(300))
        .await
        .map_err(|error| {
            format!(
                "备份已交回手机，但{}；重试时将核对手机恢复状态，或取消勾选仅完成备份交接",
                activation_failure(&error)
            )
        })?;
    let result = &record["result"];
    if result["bundle_id"] != bundle
        || result["restored"] != true
        || result["idfv"]
            .as_str()
            .and_then(|value| AppId::from_idfv(value).ok())
            .as_ref()
            != Some(id)
    {
        return Err("手机未确认目标环境完整恢复，不能标记 active".into());
    }
    recheck_handoff_identity(client, id, bundle, true).await
}

async fn execute(client: &PhoneHttpClient, command: &AppCommand) -> Result<(), String> {
    if let AppCommand::TakeoverBackup {
        backup_and_reset_active,
        app_id,
        bundle,
        backup,
        store_root,
        device_id,
        operation_id,
    } = command
    {
        if !crate::valid_bundle_id(bundle) || *backup != format!("snapshot:{}", app_id.as_str()) {
            return Err("交接备份身份无效".into());
        }
        let paths = StorePaths::in_dir(store_root.clone());
        let paths_before = paths.clone();
        let id = app_id.clone();
        let device = *device_id;
        let operation = operation_id.clone();
        tokio::task::spawn_blocking(move || {
            WorkspaceStore::open(&paths_before)?.validate_rv_takeover(&id, device, &operation)
        })
        .await
        .map_err(|_| "RV 接管检查已停止")?
        .map_err(|error| error.to_string())?;
        prepare_rv_takeover_backup(client, app_id, bundle, *backup_and_reset_active).await?;
        let state = takeover_state(client, app_id, bundle, backup).await?;
        let id = app_id.clone();
        let device = *device_id;
        let operation = operation_id.clone();
        return tokio::task::spawn_blocking(move || {
            WorkspaceStore::open(&paths)?.complete_rv_takeover(&id, device, &operation, &state)
        })
        .await
        .map_err(|_| "RV 接管保存未确认")?
        .map_err(|error| error.to_string());
    }
    let AppCommand::HandoffBackup {
        activate,
        discard_unbacked_current,
        app_id,
        bundle,
        backup,
        store_root,
        device_id,
        operation_id,
    } = command
    else {
        return Err("无效的手机交接命令".into());
    };
    if !crate::valid_bundle_id(bundle) || *backup != format!("snapshot:{}", app_id.as_str()) {
        return Err("交接备份身份无效".into());
    }
    let paths = StorePaths::in_dir(store_root.clone());
    let check_paths = paths.clone();
    let check_id = app_id.clone();
    let check_operation = operation_id.clone();
    let check_device = *device_id;
    tokio::task::spawn_blocking(move || {
        let store = WorkspaceStore::open(&check_paths)?;
        let execution = store.execution(&check_id)?;
        if execution.mode != ExecutionMode::ToPhone
            || execution.operation_id != check_operation
            || execution.device_id != Some(check_device)
        {
            return Err(StoreError::Invalid("交接状态或目标手机已改变".into()));
        }
        Ok::<_, StoreError>(())
    })
    .await
    .map_err(|_| "交接检查已停止")?
    .map_err(|error| error.to_string())?;
    let state = loop {
        let paths = paths.clone();
        let id = app_id.clone();
        let operation = operation_id.clone();
        let device = *device_id;
        let prepared = tokio::task::spawn_blocking(move || {
            let mut store = WorkspaceStore::open(&paths)?;
            let execution = store.execution(&id)?;
            if execution.device_id != Some(device) {
                return Err(StoreError::Invalid("交接目标手机已改变".into()));
            }
            store.prepare_phone_handoff(&id, &operation)
        })
        .await
        .map_err(|_| "交接准备已停止")?;
        match prepared {
            Ok(state) => break state,
            Err(StoreError::Conflict) => {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let receipt = activation_receipt(&paths, app_id, operation_id).await?;
    if receipt.is_none() {
        if *activate {
            check_phone_activation(client, app_id, bundle, *discard_unbacked_current).await?;
        }
        publish_or_confirm_handoff(
            client,
            app_id,
            bundle,
            backup,
            operation_id,
            state.manifest(),
            state.archive(),
        )
        .await?;
    } else {
        // Reservation happens only after verified publication and release. A
        // restore can change live state; retries must not upload the old archive.
        let ownership = app_state_request(
            client,
            "ownership",
            &json!({"bundle_id":bundle,"backup_id":backup}),
        )
        .await?;
        if ownership["owner"] != "phone" {
            return Err("恢复期间手机归属已改变，未继续交接".into());
        }
    }
    if *activate {
        activate_phone_backup(
            client,
            &paths,
            app_id,
            bundle,
            operation_id,
            receipt,
            *discard_unbacked_current,
        )
        .await?;
    }
    let sha = state_sha256(state.archive());
    let id = app_id.clone();
    let operation = operation_id.clone();
    let device = *device_id;
    tokio::task::spawn_blocking(move || {
        WorkspaceStore::open(&paths)?.complete_phone_handoff(&id, &operation, device, &sha)
    })
    .await
    .map_err(|_| "手机备份已校验，但本地接管状态保存未确认，请重试交接")?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "phone_handoff_tests.rs"]
mod tests;
