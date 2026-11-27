use super::super::apps_ui::app_icon;
use super::*;
use gpui_component::Sizable as _;
use rv_session::AppCommand;

// Same system exclusions as native AppState; native entitlement checks still apply.
fn backup_candidate(id: &str) -> bool {
    rv_session::valid_bundle_id(id)
        && !id.starts_with("com.apple.")
        && id != "com.82flex.TrollVNCApp"
}

#[derive(Clone)]
pub(super) struct Backup {
    pub id: String,
    name: String,
    snapshot: bool,
}
#[derive(Clone)]
pub(super) struct EnvironmentUi {
    pub open: bool,
    apps: Vec<rv_core::AppShortcut>,
    catalog_open: bool,
    records: Vec<Backup>,
    statistics: super::super::apps_ui::BackupStatistics,
    sync_accounts: bool,
    baselines: Vec<Backup>,
    current: Option<String>,
    loaded: bool,
    running: Option<bool>,
    status_failed: bool,
    restore_pending: bool,
    pub backup: Option<Backup>,
}
impl EnvironmentUi {
    pub(super) fn mark_status_failed(&mut self) {
        self.running = None;
        self.status_failed = true;
    }
    pub fn new(apps: Vec<rv_core::AppShortcut>) -> Self {
        Self {
            open: false,
            apps: apps
                .into_iter()
                .filter(|app| backup_candidate(&app.bundle_id))
                .collect(),
            catalog_open: false,
            records: vec![],
            statistics: Default::default(),
            sync_accounts: true,
            baselines: vec![],
            current: None,
            loaded: false,
            running: None,
            status_failed: false,
            restore_pending: false,
            backup: None,
        }
    }
    pub fn clear_records(&mut self) {
        self.records.clear();
        self.statistics = Default::default();
        self.sync_accounts = true;
        self.baselines.clear();
        self.current = None;
        self.loaded = false;
        self.running = None;
        self.status_failed = false;
        self.restore_pending = false;
        self.backup = None;
    }
}
impl SessionView {
    pub(crate) fn can_handoff_backup(&self) -> bool {
        self.phase == Phase::Connected && !self.view_only() && !self.functions.app_state_unsettled()
            && self.pending_home_delete.is_none()
    }
    pub(crate) fn handoff_backup(&mut self, command: AppCommand, cx: &mut Context<Self>) -> bool {
        if !self.can_handoff_backup() {
            return false;
        }
        let to_rv=matches!(&command,AppCommand::TakeoverBackup{..});
        self.handle.app(command);
        self.functions.message = if to_rv {"正在读取手机备份并交给 RV…"}
            else {"正在回写账号备份，RV 任务已停止…"}.into();
        cx.notify();
        true
    }
    pub(in crate::session_window) fn phone_handoff_result(
        &mut self, activate: bool, failure: Option<&str>, cx: &mut Context<Self>,
    ) {
        self.functions.message = match failure {
            Some(message) => format!("交接未完成：{message}。RV 任务保持停止"),
            None if activate => "最新备份已交回手机并恢复为当前环境；未自动启动 App，RV 任务保持停止".into(),
            None => "手机备份已回写校验；RV 任务保持停止".into(),
        }.into();
        cx.notify();
    }
    pub(crate) fn backup_profile_result(
        &mut self,
        id: &rv_core::workspace::AppId,
        saved: bool,
        failure: Option<&str>,
        progress: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(batch) = &mut self.apps.backup_sync { batch.finish(id.as_str(), saved); }
        self.functions.message = progress.unwrap_or_else(|| if saved {
            "账号备份已保存".into()
        } else {
            failure.unwrap_or("账号备份保存失败，请查看日志").into()
        }).into();
        cx.notify();
    }
    pub(crate) fn home_connected(&self) -> bool {
        self.phase == Phase::Connected
    }
    pub(crate) fn notify_home(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Connected && let Some(batch) = &mut self.apps.backup_sync { batch.interrupt(); }
        if let Some(id) = self.req.connection_id
            && let Some(book) = self.address_book.as_ref().and_then(WeakEntity::upgrade)
        {
            let foreground = if self.phase == Phase::Connected {
                self.apps.home_foreground()
            } else {
                None
            };
            let cx_entity = cx.entity().entity_id();
            book.update(cx, |book, cx| {
                if self.phase != Phase::Connected {
                    book.backup_sync_disconnected(cx_entity, cx);
                }
                if self.control_only {
                    book.phone_changed(id, foreground, cx);
                }
            });
        }
    }
    pub(in crate::session_window) fn close_function_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.functions.open = false;
        if self.functions.environment.open
            && !self.functions.busy
            && self.functions.operation.is_none()
        {
            self.clear_function_text(window, cx);
        }
        if self.control_only {
            if let Some(id) = self.req.connection_id
                && let Some(book) = self.address_book.as_ref().and_then(WeakEntity::upgrade)
            {
                book.update(cx, |book, cx| book.dismiss_phone_control(id, cx));
            }
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }
    pub(crate) fn delete_home_backup(
        &mut self,
        app: rv_core::workspace::AppId,
        bundle: &str,
        backup: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.check_home_backup_delete(&app, bundle, backup)?;
        let backup = format!("snapshot:{}", app.as_str());
        let scope = format!("card-delete-{}", uuid::Uuid::new_v4());
        self.pending_home_delete = Some((app, bundle.into(), backup.clone(), scope.clone()));
        self.handle.function(FunctionCommand::Scoped {
            id: scope,
            command: Box::new(FunctionCommand::Invoke {
                id: "app-delete".into(),
                text: format!("App={bundle}\n备份={backup}"),
            }),
        });
        cx.notify();
        Ok(())
    }
    pub(crate) fn check_home_backup_delete(
        &self,
        app: &rv_core::workspace::AppId,
        bundle: &str,
        backup: &str,
    ) -> Result<(), String> {
        if !self.home_connected() || self.view_only() {
            return Err("手机控制未连接或仅查看".into());
        }
        if self.pending_home_delete.is_some()
            || self.functions.app_state_unsettled()
            || self.functions.busy
            || self.functions.registration_busy()
            || self.apps.mutations_pending()
        {
            return Err("请先完成手机上的当前操作".into());
        }
        if !rv_session::valid_bundle_id(bundle)
            || backup.strip_prefix("snapshot:")
            .and_then(|id| rv_core::workspace::AppId::from_idfv(id).ok()).as_ref() != Some(app)
            || bundle.contains(['\n', '\r'])
            || backup.contains(['\n', '\r'])
        {
            return Err("备份标识无效".into());
        }
        Ok(())
    }
    pub(in crate::session_window) fn interrupt_home_backup_delete(&mut self, cx: &mut Context<Self>) {
        let Some((app, _, _, _)) = self.pending_home_delete.take() else { return; };
        let book = self.address_book.clone();
        cx.defer(move |cx| {
            if let Some(book) = book.and_then(|book| book.upgrade()) {
                book.update(cx, |book, cx| book.home_backup_deleted(app,
                    Err("手机已断线，删除结果未知；请先核对手机备份，本地卡片已保留".into()), cx));
            }
        });
        cx.notify();
    }
    pub(in crate::session_window) fn receive_home_delete(
        &mut self,
        event: &FunctionEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_home_delete.is_none() {
            return matches!(event, FunctionEvent::ForOperation { id, .. } if id.starts_with("card-delete-"));
        }
        let scope = &self.pending_home_delete.as_ref().unwrap().3;
        let event = match event {
            FunctionEvent::ForOperation { id, event } if id == scope => event.as_ref(),
            FunctionEvent::ForOperation { id, .. } if id.starts_with("card-delete-" ) => return true,
            FunctionEvent::Error(_) | FunctionEvent::Uncertain(_) => event,
            _ => return false,
        };
        let result = match event {
            FunctionEvent::State { task: 32, record } if record["status"] == "completed" => {
                Some(if rv_session::functions::uncertain_result(32, record) {
                    Err("手机删除结果未知，请先核对手机备份；本地卡片已保留".into())
                } else if record.get("error").is_some() {
                    Err(super::functions_ui::function_error_message(record).to_string())
                } else if self.pending_home_delete.as_ref().is_none_or(|(_, bundle, backup, _)| {
                    !rv_session::functions::confirmed_backup_deletion(record, bundle, backup)
                }) {
                    Err("手机删除结果与所选备份不一致，本地卡片已保留".into())
                } else {
                    Ok(())
                })
            }
            FunctionEvent::Error(message) | FunctionEvent::Uncertain(message) => {
                Some(Err(message.clone()))
            }
            _ => None,
        };
        if let Some(result) = result {
            let (app, _, _, _) = self.pending_home_delete.take().unwrap();
            if let Some(book) = self.address_book.as_ref().and_then(WeakEntity::upgrade) {
                book.update(cx, |book, cx| book.home_backup_deleted(app, result, cx));
            }
        }
        true
    }
    pub(crate) fn show_home_environment(
        &mut self,
        bundle: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.functions.app_state_unsettled() {
            self.functions.message = "备份操作正在进行".into();
            cx.notify();
            return;
        }
        self.open_app_environment(None, window, cx);
        self.requested_environment = bundle;
        self.tick_home_environment(cx);
    }
    pub(in crate::session_window) fn tick_home_environment(&mut self, cx: &mut Context<Self>) {
        if !self.functions.environment.open {
            self.requested_environment = None;
            return;
        }
        if self.functions.app_state_unsettled() {
            return;
        }
        if self.phase != Phase::Connected
            || !self.functions.available
            || self.apps.loading
            || self.apps.installed.is_empty()
        {
            return;
        }
        let Some(bundle) = self.requested_environment.take() else {
            return;
        };
        if let Some(app) = self
            .apps
            .installed
            .iter()
            .find(|a| a.bundle_id == bundle)
            .cloned()
        {
            self.functions.target_app = Some((app.bundle_id, app.name));
            self.functions.environment.clear_records();
            if !self.show_cached_environment(cx) { self.refresh_environment_statistics(cx); }
        } else {
            self.functions.message = "此 App 未安装在选中设备上".into();
            cx.notify();
        }
    }
    pub(in crate::session_window) fn environment_icon_ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = self
            .functions
            .environment
            .apps
            .iter()
            .filter(|app| backup_candidate(&app.bundle_id))
            .map(|app| app.bundle_id.clone())
            .collect();
        if self.functions.environment.catalog_open {
            ids.extend(
                self.apps
                    .installed
                    .iter()
                    .filter(|app| backup_candidate(&app.bundle_id))
                    .map(|app| app.bundle_id.clone()),
            );
        }
        ids
    }
    fn toggle_environment_app(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        if self.environment_locked()
            || !backup_candidate(id)
            || !self.apps.installed.iter().any(|app| app.bundle_id == id)
        {
            return;
        }
        let apps = &mut self.functions.environment.apps;
        if apps.iter().any(|app| app.bundle_id == id) {
            apps.retain(|app| app.bundle_id != id);
        } else {
            if apps.len() >= 32 {
                self.functions.message = "最多添加 32 个环境 App".into();
                cx.notify();
                return;
            }
            apps.push(rv_core::AppShortcut {
                bundle_id: id.into(),
                name: name.into(),
            });
        }
        if let Some(id) = self.req.connection_id
            && let Some(book) = self.address_book.as_ref().and_then(WeakEntity::upgrade)
            && let Err(error) = book.update(cx, |book, cx| {
                book.remember_environment_apps(id, self.functions.environment.apps.clone(), cx)
            })
        {
            self.functions.message = error.into();
        }
        self.request_app_icons(cx);
        cx.notify();
    }
    pub(in crate::session_window) fn return_function_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.functions.stash_panel();
        let fresh = FunctionUi::new(Vec::new(), window, cx).snapshot();
        self.functions.restore(fresh);
        self.functions.open = true;
        self.functions.environment.open = false;
        self.functions.environment.catalog_open = false;
        self.functions.selected = None;
        self.functions.target_app = None;
        self.functions.environment.clear_records();
        self.functions.category = "Apple";
        self.assistant_open = false;
        self.apps.picker_open = false;
        self.notifications.open = false;
        self.functions.message = "".into();
        self.functions.result = None;
        self.clear_function_text(window, cx);
        self.focus.focus(window, cx);
        cx.notify();
    }
    pub(in crate::session_window) fn function_editor_visible(&self) -> bool {
        !self.functions.editor_hidden
            && self.functions.selected.is_some_and(|spec| {
                !(self.functions.environment.open && matches!(spec.id, "app-list" | "app-backup-overview" | "app-status"))
            })
    }
    pub(in crate::session_window) fn app_environment_busy(&self) -> bool {
        self.environment_locked()
    }
    pub(super) fn environment_locked(&self) -> bool {
        self.external_registration_busy() || self.pending_home_delete.is_some()
            || self.apps.backup_sync.as_ref().is_some_and(|batch| batch.running())
            || (self.functions.selected.is_some_and(|spec| spec.task == 32) && self.functions.busy)
    }
    pub(in crate::session_window) fn open_app_environment(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.functions.stash_panel();
        let fresh = FunctionUi::new(Vec::new(), window, cx).snapshot();
        self.functions.restore(fresh);
        self.functions.open = true;
        self.functions.environment.open = true;
        self.functions.category = "App 环境";
        self.functions.environment.catalog_open = false;
        self.functions.selected = None;
        self.functions.target_app = None;
        self.functions.environment.clear_records();
        self.functions.message = "".into();
        self.functions.result = None;
        self.assistant_open = false;
        self.apps.picker_open = false;
        self.notifications.open = false;
        self.clear_function_text(window, cx);
        self.focus.focus(window, cx);
        if let Some(id) = id {
            if !backup_candidate(id) {
                self.functions.message = "此 App 不支持环境备份".into();
                cx.notify();
                return;
            }
            if let Some(app) = self
                .apps
                .installed
                .iter()
                .find(|app| app.bundle_id == id)
                .cloned()
            {
                self.choose_environment_app(&app.bundle_id, &app.name, window, cx);
            } else {
                self.functions.message = "请等待手机 App 列表加载，或刷新后选择".into();
                self.refresh_apps(cx);
            }
        }
        cx.notify();
    }
    fn choose_environment_app(
        &mut self,
        id: &str,
        name: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.environment_locked()
            || !backup_candidate(id)
            || !self.apps.installed.iter().any(|app| app.bundle_id == id)
        {
            return;
        }
        self.requested_environment = None;
        self.functions.target_app = Some((id.into(), name.into()));
        self.functions.environment.clear_records();
        if !self.show_cached_environment(cx) { self.refresh_environment_statistics(cx); }
    }
    fn present_environment_catalogue(&mut self,_app_id:&str,result:&serde_json::Value) {
            let archives: Vec<Backup> = result["backups"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["kind"] == "snapshot" || row["kind"] == "baseline")
                .filter_map(|row| {
                    let id = row["backup_id"].as_str()?.to_string();
                    Some(Backup {
                        snapshot: row["kind"] == "snapshot",
                        name: row["display_name"]
                            .as_str()
                            .filter(|name| !name.is_empty())
                            .unwrap_or(&id)
                            .to_string(),
                        id,
                    })
                })
                .collect();
            let (snapshots, baselines): (Vec<Backup>, Vec<Backup>) = archives.into_iter().partition(|backup| backup.snapshot);
            let mut statistics = super::super::apps_ui::BackupStatistics::default();
            for row in result["backups"].as_array().into_iter().flatten().filter(|row| row["kind"] == "snapshot") {
                let date = row["date"].as_str().and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok()).map(|date| date.timestamp());
                let owner = row.get("owner").map(|owner| owner.as_str().unwrap_or("unknown"));
                statistics.add(owner, row["size"].as_u64(), date);
            }
            self.functions.environment.statistics = statistics;
            self.functions.environment.records = snapshots;
            self.functions.environment.baselines = baselines;
            self.functions.environment.current =
                result["current_backup_id"].as_str().map(str::to_owned);
            self.functions.environment.restore_pending =
                result["restore_pending"].as_bool().unwrap_or(false);
        self.functions.environment.loaded=true;
        self.functions.selected=None;
    }
    fn show_cached_environment(&mut self,cx:&mut Context<Self>)->bool {
        let Some((bundle,_))=self.functions.target_app.as_ref() else { return false; };
        let Some(device)=self.req.connection_id else { return false; };
        let Some(paths)=self.apps.cache_paths.as_ref() else { return false; };
        let cached=rv_core::workspace::WorkspaceStore::open(paths).and_then(|store|store.phone_state(device,bundle));
        let Ok(Some(cached))=cached else { return false; };
        if cached["bundle_id"].as_str()!=Some(bundle.as_str()) || !cached["backups"].is_array() { return false; }
        let bundle=bundle.clone();
        self.present_environment_catalogue(&bundle,&cached);
        self.functions.message="".into();
        cx.notify();
        true
    }
    fn refresh_environment(&mut self, cx: &mut Context<Self>) {
        self.request_environment_catalogue(true, cx);
    }
    fn refresh_environment_statistics(&mut self, cx: &mut Context<Self>) {
        self.request_environment_catalogue(false, cx);
    }
    fn request_environment_catalogue(&mut self, sync_accounts: bool, cx: &mut Context<Self>) {
        if self.environment_locked()
            || !self.functions.available
            || self.phase != Phase::Connected
            || self.view_only()
        {
            return;
        }
        let Some((id, _)) = &self.functions.target_app else {
            return;
        };
        if !backup_candidate(id) {
            return;
        }
        self.functions.environment.sync_accounts = sync_accounts;
        let spec = if sync_accounts { OPERATIONS.iter().find(|spec| spec.id == "app-list").unwrap() }
            else { &rv_session::functions::BACKUP_OVERVIEW };
        self.send_function_command(FunctionCommand::Invoke {
            id: spec.id.into(), text: format!("App={id}"),
        });
        self.functions.selected = Some(spec);
        self.functions.busy = true;
        let mut progress = super::super::apps_ui::BackupSyncProgress::new(id.clone());
        progress.statistics_only = !sync_accounts;
        self.apps.backup_sync = Some(progress);
        self.functions.message = "正在读取备份…".into();
        cx.notify();
    }
    pub(super) fn finish_environment_operation(
        &mut self,
        record: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let Some(spec) = self.functions.selected else {
            return;
        };
        if spec.id == rv_session::functions::BACKUP_OVERVIEW.id {
            let bundle = self.functions.target_app.as_ref().map(|(bundle,_)| bundle.as_str()).unwrap_or("");
            let parsed = if self.functions.uncertain || record.get("error").is_some() { None }
                else { Some(rv_session::parse_backup_overview(bundle, &record["result"])) };
            match parsed {
                Some(Ok(overview)) => {
                    self.functions.environment.statistics = super::super::apps_ui::BackupStatistics {
                        total:overview.backup_count, phone:overview.phone_count, rv:overview.rv_count,
                        bytes:overview.total_size_bytes, latest:overview.latest_backup_at,
                    };
                    self.functions.environment.loaded = true;
                    if let Some(batch) = self.apps.backup_sync.as_mut().filter(|batch| batch.statistics_only && batch.bundle == bundle) { batch.start([]); }
                }
                other => {
                    if let Some(batch) = self.apps.backup_sync.as_mut().filter(|batch| batch.statistics_only && batch.bundle == bundle) { batch.interrupt(); }
                    if let Some(Err(error)) = other { self.functions.message = error.into(); }
                }
            }
            self.functions.selected = None;
            return;
        }
        if spec.id == "app-status" {
            let result = &record["result"];
            let matches_app = self
                .functions
                .target_app
                .as_ref()
                .is_some_and(|(id, _)| result["bundle_id"].as_str() == Some(id));
            let running = result["running"].as_bool().filter(|_| {
                matches_app && !self.functions.uncertain && record.get("error").is_none()
            });
            self.functions.environment.running = running;
            self.functions.environment.status_failed = running.is_none();
            self.functions.selected = None;
            if running.is_some() {
                self.functions.message = "".into();
            } else if record.get("error").is_none() && !self.functions.uncertain {
                self.functions.message = "运行状态返回无效".into();
            }
            return;
        }
        if self.functions.uncertain || record.get("error").is_some() {
            if spec.id == "app-list" && let Some(batch) = &mut self.apps.backup_sync { batch.interrupt(); }
            if matches!(
                spec.id,
                "app-save" | "app-switch" | "app-edit" | "app-delete" | "app-baseline"
            ) {
                self.functions.selected = None;
                self.functions.environment.backup = None;
                self.refresh_environment_statistics(cx);
            }
            return;
        }
        if spec.id == "app-list" {
            let result = &record["result"];
            let Some((id, _)) = &self.functions.target_app else {
                return;
            };
            if result["bundle_id"].as_str() != Some(id) || !result["backups"].is_array() {
                if let Some(batch) = &mut self.apps.backup_sync { batch.interrupt(); }
                self.functions.message = "备份列表回复与所选 App 不匹配，请刷新".into();
                self.functions.selected = None;
                return;
            }
            let app_id = id.clone();
            let sync_accounts = self.functions.environment.sync_accounts;
            let mut progress = super::super::apps_ui::BackupSyncProgress::new(app_id.clone());
            progress.statistics_only = !sync_accounts;
            self.apps.backup_sync = Some(progress);
            self.present_environment_catalogue(&app_id,result);
            if !sync_accounts {
                if let Some(batch) = &mut self.apps.backup_sync { batch.start([]); }
            } else if let Some(device) = self.req.connection_id
                && let Some(book) = self.address_book.as_ref().and_then(WeakEntity::upgrade)
            {
                let view = cx.entity().downgrade();
                let owner = cx.entity().entity_id();
                let bundle = app_id.clone();
                let book_weak = book.downgrade();
                book.update(cx, |book, cx| {
                    book.sync_phone_backups(device, &app_id, result, owner, move |missing, cx| {
                        let queued = view.update(cx, |view, cx| {
                            if view.phase != Phase::Connected { return false; }
                            let missing = match missing {
                                Ok(missing) => missing,
                                Err(_) => {
                                    if let Some(batch) = &mut view.apps.backup_sync { batch.interrupt(); }
                                    cx.notify();
                                    return false;
                                }
                            };
                            if let Some(batch) = &mut view.apps.backup_sync {
                                batch.start(missing.iter().map(|id| id.as_str().to_owned()));
                            }
                            for app_id in missing {
                                view.handle.app(AppCommand::ReadProfile {
                                    backup: format!("snapshot:{}", app_id.as_str()),
                                    app_id, bundle: bundle.clone(),
                                });
                            }
                            cx.notify();
                            true
                        }).unwrap_or(false);
                        if !queued && let Some(book) = book_weak.upgrade() {
                            book.update(cx, |book, cx| book.backup_sync_disconnected(owner, cx));
                        }
                    }, cx);
                });
            } else if let Some(batch) = &mut self.apps.backup_sync {
                batch.interrupt();
            }
            self.functions.environment.loaded = true;
            self.functions.selected = None;
            self.functions.message = String::new().into();
        } else if matches!(
            spec.id,
            "app-save" | "app-switch" | "app-edit" | "app-delete" | "app-baseline"
        ) {
            self.functions.selected = None;
            self.functions.environment.backup = None;
            self.refresh_environment_statistics(cx);
        }
    }
    pub(super) fn backup_directory_error(&mut self) {
        if let Some(spec) = self.functions.selected.filter(|spec| matches!(spec.id,"app-list"|"app-backup-overview"))
            && let Some(batch) = self.apps.backup_sync.as_mut().filter(|batch| batch.statistics_only == (spec.id == "app-backup-overview")) {
            batch.interrupt();
        }
    }
    pub(super) fn function_has_text(&self, spec: &OperationSpec) -> bool {
        if matches!(spec.id, "apple-logout" | "cloud-logout") {
            return false;
        }
        let contextual_backup =
            self.functions.environment.open && self.functions.environment.backup.is_some();
        spec.fields.len()
            > usize::from(needs_app(spec))
                + usize::from(contextual_backup && spec.fields.contains(&"backup_id"))
    }
    pub(super) fn render_environment_context(&self, cx: &Context<Self>) -> impl IntoElement {
        let target = self.functions.target_app.as_ref();
        crate::ui::tool_actions()
            .when_some(target, |row, (id, name)| {
                row.child(app_icon(self.apps.icon_for(id), 24.))
                    .child(div().text_sm().child(name.clone()))
            })
            .when_some(self.functions.environment.backup.as_ref(), |row, backup| {
                row.child(
                    div()
                        .text_xs()
                        .text_color(theme::muted(cx))
                        .text_ellipsis()
                        .child(backup.name.clone()),
                )
            })
    }
    pub(super) fn render_app_environment(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editor = self.function_editor_visible();
        let side = width >= 900. && height >= 480.;
        h_flex()
            .id("function-panel")
            .debug_selector(|| "function-panel".into())
            .absolute()
            .top(px(8.))
            .right(px(8.))
            .gap(px(10.))
            .items_start()
            .when(editor, |panel| {
                panel.child(self.render_function_editor(width, height, side, cx))
            })
            .when(!editor || side, |panel| {
                panel.child(self.render_environment_browser(width, height, cx))
            })
            .into_any_element()
    }
    fn render_environment_browser(
        &self,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let locked = self.environment_locked();
        let disabled = locked
            || !self.functions.available
            || self.view_only()
            || self.phase != Phase::Connected;
        let catalog = self.functions.environment.catalog_open;
        let environment_apps: Vec<_> = if catalog {
            self.apps
                .installed
                .iter()
                .filter(|app| backup_candidate(&app.bundle_id))
                .map(|app| (app.bundle_id.clone(), app.name.clone()))
                .collect()
        } else {
            self.functions
                .environment
                .apps
                .iter()
                .filter(|app| {
                    backup_candidate(&app.bundle_id)
                        && self
                            .apps
                            .installed
                            .iter()
                            .any(|installed| installed.bundle_id == app.bundle_id)
                })
                .map(|app| (app.bundle_id.clone(), app.name.clone()))
                .collect()
        };
        let target = self.functions.target_app.clone();
        crate::ui::tool_panel(cx)
            .id("app-environment")
            .debug_selector(|| "app-environment".into())
            .w(px(360f32.min(width - 16.)))
            .max_h(px((height - 16.).max(100.)))
            .overflow_y_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .when(target.is_some(), |panel| {
                panel.child(
                    crate::ui::tool_actions()
                        .child(
                            Button::new("environment-back")
                                .ghost()
                                .icon(IconName::ChevronLeft)
                                .disabled(locked)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.functions.target_app.is_some() {
                                        this.open_app_environment(None, window, cx);
                                    } else {
                                        this.functions.environment.open = false;
                                        this.functions.selected = None;
                                        cx.notify();
                                    }
                                })),
                        )
                        .when_some(target.as_ref(), |row, (id, _)| {
                            row.child(app_icon(self.apps.icon_for(id), 24.))
                        })
                        .child(
                            div().flex_1().font_semibold().child(
                                target
                                    .as_ref()
                                    .map(|(_, name)| name.clone())
                                    .unwrap_or("App 环境与备份".into()),
                            ),
                        )
                        .child(
                            Button::new("environment-close")
                                .ghost()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_function_panel(window, cx);
                                })),
                        ),
                )
            })
            .when(target.is_none(), |panel| {
                panel
                    .child(self.render_function_navigation(cx))
                    .when(catalog, |panel| {
                        panel.child(
                            h_flex()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::muted(cx))
                                        .child("添加环境 App"),
                                )
                                .child(
                                    Button::new("environment-catalog-done")
                                        .ghost()
                                        .label("完成")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.functions.environment.catalog_open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_start()
                            .children(environment_apps.iter().map(|(id, name)| {
                                let id = id.clone();
                                let name = name.clone();
                                let selected = self
                                    .functions
                                    .environment
                                    .apps
                                    .iter()
                                    .any(|app| app.bundle_id == id);
                                v_flex()
                                    .id(SharedString::from(format!("environment-app-{id}")))
                                    .debug_selector({
                                        let id = id.clone();
                                        move || format!("environment-app-{id}")
                                    })
                                    .relative()
                                    .w(px(80.))
                                    .h(px(80.))
                                    .gap_2()
                                    .items_center()
                                    .justify_center()
                                    .rounded(theme::radius(cx))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::hover(cx)))
                                    .child(app_icon(self.apps.icon_for(&id), 38.))
                                    .child(
                                        div()
                                            .w(px(70.))
                                            .text_xs()
                                            .text_center()
                                            .text_ellipsis()
                                            .child(name.clone()),
                                    )
                                    .when(catalog && selected, |tile| {
                                        tile.child(
                                            div()
                                                .absolute()
                                                .top_1()
                                                .right_1()
                                                .text_color(theme::accent(cx))
                                                .child(Icon::new(IconName::Check)),
                                        )
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if catalog {
                                            this.toggle_environment_app(&id, &name, cx);
                                        } else {
                                            this.choose_environment_app(&id, &name, window, cx);
                                        }
                                    }))
                            }))
                            .when(!catalog, |grid| {
                                grid.child(
                                    div().size(px(80.)).child(
                                        Button::new("environment-add-app")
                                            .debug_selector(|| "environment-add-app".into())
                                            .ghost()
                                            .size_full()
                                            .accessibility_label("添加 App")
                                            .child(
                                                v_flex().gap_2().items_center().child(
                                                    div()
                                                        .size(px(38.))
                                                        .border_1()
                                                        .rounded(theme::radius(cx))
                                                        .border_color(theme::line(cx))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(Icon::new(IconName::Plus)),
                                                ),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if this.environment_locked() {
                                                    return;
                                                }
                                                this.functions.environment.catalog_open = true;
                                                this.apps.picker_open = false;
                                                this.refresh_apps(cx);
                                                cx.notify();
                                            })),
                                    ),
                                )
                            }),
                    )
                    .when(environment_apps.is_empty(), |panel| {
                        panel.child(div().text_color(theme::muted(cx)).child(if catalog {
                            "暂无可添加的 App"
                        } else {
                            "点击 + 添加 App"
                        }))
                    })
            })
            .when_some(target.as_ref(), |panel, (_id, _)| {
                let stats = &self.functions.environment.statistics;
                let loaded = self.functions.environment.loaded;
                let size = loaded.then_some(stats.bytes).flatten().map(crate::file_transfer_window::format_size).unwrap_or_else(|| "—".into());
                let latest = stats.latest.and_then(|date| chrono::DateTime::from_timestamp(date, 0))
                    .map(|date| date.with_timezone(&chrono::Local).format("%m/%d %H:%M").to_string()).unwrap_or_else(|| "—".into());
                panel
                    .child(backup_ownership_chart(stats, loaded, cx))
                    .child(h_flex().justify_between().text_xs().text_color(theme::muted(cx))
                        .child(backup_stat("backup-size", Icon::new(IconName::HardDrive), size, "备份大小"))
                        .child(backup_stat("backup-latest", Icon::new(FunctionIcon::Recent), latest, "最近备份时间")))
                    .child(crate::ui::tool_actions().debug_selector(|| "environment-actions".into())
                        .child(div().flex_1())
                        .child(Button::new("environment-refresh").ghost().debug_selector(|| "environment-refresh".into())
                            .icon(FunctionIcon::Refresh).label("刷新统计").accessibility_label("刷新统计").disabled(disabled)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_environment_statistics(cx))))
                        .child(Button::new("environment-sync").primary().debug_selector(|| "environment-sync".into())
                            .icon(IconName::ArrowDown).label("同步备份").accessibility_label("同步备份").disabled(disabled)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_environment(cx)))))
            })
            .when_some(self.apps.backup_sync.as_ref().filter(|batch| {
                self.functions.target_app.as_ref().is_some_and(|(bundle, _)| bundle == &batch.bundle)
            }), |panel, batch| {
                use gpui_component::{alert::Alert, progress::Progress};
                let message = batch.message();
                let alert = if batch.running() { Alert::info("backup-sync-status", message).small() }
                    else if batch.interrupted || batch.failed > 0 { Alert::warning("backup-sync-status", message).small() }
                    else { Alert::success("backup-sync-status", message).small() };
                panel.child(div().flex().flex_col().gap_2().child(alert).when(batch.running(), |body| {
                    body.child(Progress::new("backup-sync-progress").loading(batch.preparing)
                        .value(batch.percent()).accessibility_label("账号备份同步进度"))
                }))
            })
            .when(
                self.apps.backup_sync.as_ref().is_none_or(|batch| self.functions.target_app.as_ref().is_none_or(|(bundle, _)| bundle != &batch.bundle))
                    && !self.functions.message.is_empty()
                    && !(self.functions.busy
                        && self
                            .functions
                            .selected
                            .is_some_and(|spec| spec.id == "app-list")),
                |panel| {
                    panel.child(
                        gpui_component::alert::Alert::info("backup-directory-status", self.functions.message.clone()),
                    )
                },
            )
    }
    pub(in crate::session_window) fn rv_takeover_result(
        &mut self, failure: Option<&str>, cx: &mut Context<Self>,
    ) {
        self.functions.message = match failure {
            None => "已采用手机备份凭据，Token 由 RV 刷新".into(),
            Some(message) => format!("交给 RV 未完成：{message}"),
        }.into();
        cx.notify();
    }

}
fn backup_ownership_chart(stats: &super::super::apps_ui::BackupStatistics, loaded: bool, cx: &App) -> AnyElement {
    use gpui_component::{chart::PieChart, tag::Tag};
    let phone_color = theme::backup_phone_chart(cx);
    let rv_color = theme::backup_rv_chart(cx);
    let neutral = theme::line(cx);
    let unknown = stats.total.saturating_sub(stats.phone.saturating_add(stats.rv));
    let mut slices: Vec<(f32, Hsla)> = Vec::new();
    if loaded && stats.total > 0 {
        if stats.phone > 0 { slices.push((stats.phone as f32, phone_color)); }
        if stats.rv > 0 { slices.push((stats.rv as f32, rv_color)); }
        if unknown > 0 { slices.push((unknown as f32, neutral)); }
    }
    if slices.is_empty() { slices.push((1., neutral)); }
    let count = |value: u64| if loaded { value.to_string() } else { "—".into() };
    let legend = |id: &'static str, icon: Icon, value: u64, label: &'static str| {
        let percentage = if loaded && stats.total > 0 {
            format!("{:.1}%", value as f64 / stats.total as f64 * 100.)
        } else { "—".into() };
        h_flex().id(id).debug_selector(move || id.into()).justify_between().gap_3()
            .role(Role::Group).aria_label(format!("{label}：{}，{percentage}",count(value)))
            .child(h_flex().gap_2().items_center().child(icon.small())
                .child(Tag::secondary().small().child(count(value))))
            .child(crate::typography::caption(percentage, cx))
    };
    h_flex().id("backup-statistics").debug_selector(|| "backup-statistics".into()).gap_4().items_center()
        .child(div().id("backup-ownership-chart").debug_selector(|| "backup-ownership-chart".into())
            .relative().size(px(88.)).flex_shrink_0().role(Role::Group)
            .aria_label(format!("备份归属占比，总数 {}",count(stats.total)))
            .child(PieChart::new(slices).value(|slice| slice.0).color(|slice| slice.1)
                .inner_radius(29.).outer_radius(39.).pad_angle(0.025))
            .child(v_flex().id("backup-count").absolute().top_0().left_0().size_full()
                .items_center().justify_center()
                .child(div().text_sm().font_semibold().child(count(stats.total)))))
        .child(v_flex().flex_1().min_w_0().gap_2()
            .child(legend("backup-phone-count", Icon::new(FunctionIcon::Smartphone).text_color(phone_color), stats.phone, "手机归属"))
            .child(legend("backup-rv-count", Icon::new(FunctionIcon::Monitor).text_color(rv_color), stats.rv, "RV 归属"))
            .when(loaded && unknown > 0, |body| body.child(
                legend("backup-unknown-count", Icon::new(IconName::Info).text_color(theme::muted(cx)), unknown, "归属未知"))))
        .into_any_element()
}
fn backup_stat(id: &'static str, icon: Icon, value: String, label: &'static str) -> impl IntoElement {
    h_flex().id(id).gap_1().items_center().role(Role::Group)
        .aria_label(format!("{label}：{value}"))
        .child(icon.small()).child(value)
}
pub(super) fn environment_progress_label(progress: &serde_json::Value) -> String {
    let phase = match progress["phase"].as_str() {
        Some("backup") => "备份当前环境",
        Some("restore") => "恢复目标环境",
        Some("baseline") => "创建基线",
        _ => "处理环境",
    };
    let stage = match progress["stage"].as_str() {
        Some("prepare") => "准备",
        Some("copy") => "复制文件",
        Some("verify_files") => "校验文件",
        Some("keychain") | Some("verify_keychain") => "处理凭据",
        Some("identity") | Some("verify_identity") => "处理身份",
        Some("publish") => "保存备份",
        Some("preferences") | Some("verify_preferences") => "刷新设置",
        Some("complete") => "完成",
        _ => "",
    };
    if progress.is_null() {
        String::new()
    } else if stage.is_empty() {
        phase.into()
    } else {
        format!("{phase} · {stage}")
    }
}
pub(super) fn example(spec: &OperationSpec, has_backup: bool) -> String {
    function_example(spec)
        .lines()
        .filter(|line| !has_backup || !line.starts_with("备份="))
        .collect::<Vec<_>>()
        .join("\n")
}
pub(super) fn operation_text(
    spec: &OperationSpec,
    app: &str,
    backup: Option<&str>,
    text: &str,
) -> String {
    if let Some(backup) = backup.filter(|_| spec.fields.contains(&"backup_id")) {
        let named = text.trim().is_empty()
            || text
                .lines()
                .find(|line| !line.trim().is_empty())
                .is_some_and(|line| {
                    line.split_once('=').is_some_and(|(key, _)| {
                        matches!(
                            key.trim(),
                            "App"
                                | "应用"
                                | "bundle_id"
                                | "备份"
                                | "backup_id"
                                | "名称"
                                | "display_name"
                                | "备注"
                                | "note"
                                | "放弃当前环境"
                                | "discard_current"
                        )
                    })
                });
        if named {
            format!("App={app}\n备份={backup}\n{text}")
        } else {
            format!("{app}----{backup}----{text}")
        }
    } else {
        function_app_text(app, text)
    }
}

#[cfg(test)]
impl SessionView {
    pub(crate) fn preview_backup_directory_reply(&mut self, bundle: &str, result: serde_json::Value, cx: &mut Context<Self>) {
        self.functions.target_app = Some((bundle.into(), "Vinted".into()));
        self.functions.selected = OPERATIONS.iter().find(|spec| spec.id == "app-list");
        self.finish_environment_operation(&serde_json::json!({"status":"completed","result":result}), cx);
    }
    pub(in crate::session_window) fn preview_environment(
        &mut self,
        state: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut shortcuts = rv_core::default_app_shortcuts();
        shortcuts.extend([
            rv_core::AppShortcut {
                bundle_id: "fr.vinted".into(),
                name: "Vinted".into(),
            },
            rv_core::AppShortcut {
                bundle_id: "com.hydra.projectx".into(),
                name: "ProjectX".into(),
            },
        ]);
        self.functions.environment.apps = shortcuts
            .iter()
            .filter(|app| backup_candidate(&app.bundle_id))
            .cloned()
            .collect();
        let apps = shortcuts
            .into_iter()
            .map(|app| rv_session::RemoteApp {
                bundle_id: app.bundle_id,
                name: app.name,
                can_launch: true,
                can_terminate: true,
            })
            .collect();
        self.apply_app_event(
            rv_session::AppEvent::Capabilities(rv_session::AppCapabilities {
                list: true,
                launch: true,
                terminate: true,
                control: true,
                ..Default::default()
            }),
            cx,
        );
        self.apply_app_event(rv_session::AppEvent::List(apps), cx);
        self.apply_function_event(FunctionEvent::Available(true), cx);
        self.open_app_environment(None, window, cx);
        if state == "common" || state == "catalog" {
            self.functions.environment.catalog_open = state == "catalog";
            return;
        }
        self.choose_environment_app("fr.vinted", "Vinted", window, cx);
        self.functions.selected = OPERATIONS.iter().find(|spec| spec.id == "app-list");
        self.apply_function_event(FunctionEvent::State {task:32,record:serde_json::json!({"operation_id":"preview-list","status":"completed","result":{"bundle_id":"fr.vinted","current_backup_id":"snapshot:current","backups":[
            {"backup_id":"snapshot:current","kind":"snapshot","display_name":"工作账号 A","note":"日常使用","date":"2026-10-10 10:20"},
            {"backup_id":"snapshot:spare","kind":"snapshot","display_name":"备用账号 B","note":"备用环境","date":"2026-10-09 18:45"},
            {"backup_id":"baseline:1","kind":"baseline","display_name":"空白基线","note":"首次启动前","date":"2026-10-08 09:12"}
        ]}})}, cx);
    }
}

#[cfg(test)]
mod tests {
    fn unscoped(cmd: rv_session::SessionCommand) -> rv_session::SessionCommand {
        match cmd {
            rv_session::SessionCommand::Function(FunctionCommand::Scoped { command, .. }) => {
                rv_session::SessionCommand::Function(*command)
            }
            c => c,
        }
    }

    use super::super::super::ui_tests::setup;
    use super::super::{FunctionCommand, FunctionEvent, OPERATIONS, parse_operation};
    use super::{SessionView, operation_text};
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
    use rv_session::SessionCommand;

    fn fixture(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.preview_environment("records", window, cx)
            })
        });
    }
    #[gpui::test]
    fn overview_shows_metrics_and_actions_without_account_rows(cx: &mut TestAppContext) {
        let (view,cx,_peer)=setup(cx,false);
        fixture(&view,cx);
        cx.update(|window,cx|window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("backup-statistics").is_some());
        assert!(cx.debug_bounds("environment-refresh").is_some());
        assert!(cx.debug_bounds("environment-sync").is_some());
        assert!(cx.debug_bounds("environment-backups").is_none());
        assert!(cx.debug_bounds("backup-menu-snapshot:current").is_none());
        assert!(cx.debug_bounds("takeover-snapshot:current").is_none());
        view.read_with(cx,|view,_|assert_eq!(view.functions.environment.statistics.total,2));
    }
    #[gpui::test]
    fn opening_cached_backups_is_local_and_only_refresh_requests_the_phone(cx:&mut TestAppContext) {
        let (view,cx,mut peer)=setup(cx,false);
        cx.update(|window,cx|view.update(cx,|view,cx|view.preview_environment("common",window,cx)));
        while peer.commands.try_recv().is_ok() {}
        let dir=tempfile::tempdir().unwrap();
        let paths=rv_core::StorePaths::in_dir(dir.path().into());
        let mut book=rv_core::AddressBook::load(paths.clone()).unwrap();
        let mut phone=rv_core::Connection::new("fixture","example.invalid",5900);
        phone.id=view.read_with(cx,|view,_|view.req.connection_id.unwrap());
        book.upsert(phone.clone());book.save().unwrap();
        let id=uuid::Uuid::new_v4().to_string().to_uppercase();
        let directory=serde_json::json!({"bundle_id":"fr.vinted","backups":[{"kind":"snapshot","idfv":id,"backup_id":format!("snapshot:{id}"),"display_name":"cached backup","owner":"rv"}]});
        let mut store=rv_core::workspace::WorkspaceStore::open(&paths).unwrap();
        store.sync_backups(phone.id,"fr.vinted",&directory).unwrap();
        for _ in 0..2 {
            cx.update(|window,cx|view.update(cx,|view,cx| {
                view.apps.cache_paths=Some(paths.clone());
                view.show_home_environment(Some("fr.vinted".into()),window,cx);
                assert_eq!(view.functions.environment.records.len(),1);
                assert_eq!(view.functions.environment.records[0].name,"cached backup");
                assert!(view.functions.environment.loaded);
            }));
            assert!(peer.commands.try_recv().is_err(),"opening cached list must not query/read profiles from phone");
        }
        cx.update(|_,cx|view.update(cx,|view,cx|view.refresh_environment(cx)));
        let commands:Vec<_>=std::iter::from_fn(||peer.commands.try_recv().ok().map(unscoped)).collect();
        assert_eq!(commands.iter().filter(|cmd|matches!(cmd,SessionCommand::Function(FunctionCommand::Invoke{id,..}) if id=="app-list")).count(),1);
        assert_eq!(store.phone_state(phone.id,"fr.vinted").unwrap(),Some(directory));
    }
    #[gpui::test]
    fn large_catalogue_is_summarized_without_rendering_backup_rows(cx: &mut TestAppContext) {
        let (view,cx,_peer)=setup(cx,false);
        fixture(&view,cx);
        cx.update(|_,cx|view.update(cx,|view,cx| {
            let backups:Vec<_>=(0..141).map(|i|serde_json::json!({"backup_id":format!("snapshot:{i}"),"kind":"snapshot","owner":"phone","size":64,"date":"2026-11-15T04:16:25Z"})).collect();
            view.present_environment_catalogue("fr.vinted",&serde_json::json!({"bundle_id":"fr.vinted","backups":backups}));
            cx.notify();
        }));
        cx.update(|window,cx|window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("backup-statistics").is_some());
        assert!(cx.debug_bounds("environment-backups").is_none());
        view.read_with(cx,|view,_| {
            let stats=&view.functions.environment.statistics;
            assert_eq!((stats.total,stats.phone,stats.rv,stats.bytes),(141,141,0,Some(141*64)));
        });
    }
    #[gpui::test]
    fn home_backup_browse_keeps_active_and_stashed_operations(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        fixture(&view, cx);
        while peer.commands.try_recv().is_ok() {}
        for stashed in [false, true] {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.functions.selected = OPERATIONS.iter().find(|s| s.id == "app-edit");
                    view.functions.busy = true;
                    view.functions.operation = Some((32, "original-operation".into()));
                    if stashed {
                        view.functions.stash_panel();
                        view.functions.selected = None;
                        view.functions.busy = false;
                        view.functions.operation = None;
                    }
                    let selected = view.functions.selected.map(|s| s.id);
                    let operation = view.functions.operation.clone();
                    view.show_home_environment(Some("other.app".into()), window, cx);
                    assert_eq!(view.functions.selected.map(|s| s.id), selected);
                    assert_eq!(view.functions.operation, operation);
                    assert!(view.functions.app_state_unsettled());
                    view.requested_environment = Some("other.app".into());
                    view.tick_home_environment(cx);
                    assert_eq!(view.requested_environment.as_deref(), Some("other.app"));
                })
            });
            assert!(peer.commands.try_recv().is_err());
        }
    }
    #[gpui::test]
    fn environment_catalog_is_independent_and_excludes_system_apps(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.preview_environment("common", window, cx)
            })
        });
        let shortcuts = view.read_with(cx, |view, _| view.apps.shortcuts.clone());
        while peer.commands.try_recv().map(unscoped).is_ok() {}
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            cx.debug_bounds("environment-app-com.apple.mobilesafari")
                .is_none()
        );
        assert!(cx.debug_bounds("environment-app-fr.vinted").is_some());
        let add = cx.debug_bounds("environment-add-app").unwrap();
        cx.simulate_click(add.center(), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |view, _| {
            assert!(!view.apps.picker_open);
            assert!(view.functions.environment.catalog_open);
        });
        assert!(cx.debug_bounds("app-picker").is_none());
        assert!(
            cx.debug_bounds("environment-app-com.apple.AppStore")
                .is_none()
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.toggle_environment_app("fr.vinted", "Vinted", cx);
                assert!(
                    !view
                        .functions
                        .environment
                        .apps
                        .iter()
                        .any(|app| app.bundle_id == "fr.vinted")
                );
                assert_eq!(view.apps.shortcuts, shortcuts);
                view.choose_environment_app("com.apple.mobilesafari", "Safari", window, cx);
                assert!(view.functions.target_app.is_none());
                view.toggle_environment_app("com.apple.AppStore", "App Store", cx);
                assert!(
                    !view
                        .functions
                        .environment
                        .apps
                        .iter()
                        .any(|app| app.bundle_id.starts_with("com.apple."))
                );
            })
        });
        assert!(
            std::iter::from_fn(|| peer.commands.try_recv().map(unscoped).ok())
                .all(|command| !matches!(command, SessionCommand::Function(_)))
        );
    }
    #[gpui::test]
    fn app_first_grid_opens_compact_overview_without_record_takeover(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.preview_environment("common", window, cx)
            })
        });
        while peer.commands.try_recv().map(unscoped).is_ok() {}
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("environment-app-fr.vinted").is_some());
        assert!(cx.debug_bounds("function-execute").is_none());
        let app = cx.debug_bounds("environment-app-fr.vinted").unwrap();
        cx.simulate_click(app.center(), Modifiers::default());
        let commands: Vec<_> =
            std::iter::from_fn(|| peer.commands.try_recv().map(unscoped).ok()).collect();
        assert_eq!(
            commands
                .iter()
                .filter(|cmd| matches!(cmd, SessionCommand::Function(_)))
                .count(),
            1
        );
        assert!(commands.iter().any(|cmd|matches!(cmd,SessionCommand::Function(FunctionCommand::Invoke{id,text}) if id=="app-backup-overview" && text=="App=fr.vinted")));
        fixture(&view, cx);
        while peer.commands.try_recv().map(unscoped).is_ok() {}
        cx.simulate_resize(size(px(640.), px(400.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("switch-baseline:1").is_none());
        let actions = cx.debug_bounds("environment-actions").unwrap();
        for selector in ["environment-refresh"] {
            let button = cx.debug_bounds(selector).unwrap();
            assert!(button.left() >= actions.left() && button.right() <= actions.right());
            assert!(button.top() >= actions.top() && button.bottom() <= actions.bottom());
        }
        view.read_with(cx, |view, _| {
            assert_eq!(view.functions.environment.records.len(), 2);
            assert!(
                view.functions
                    .environment
                    .records
                    .iter()
                    .all(|backup| backup.snapshot)
            );
            assert_eq!(view.functions.environment.records[0].name, "工作账号 A");
        });
        assert!(cx.debug_bounds("switch-snapshot:spare").is_none());
        assert!(cx.debug_bounds("takeover-snapshot:spare").is_none());
        assert!(cx.debug_bounds("environment-sync").is_some());
        assert!(
            std::iter::from_fn(|| peer.commands.try_recv().map(unscoped).ok())
                .all(|command| !matches!(command, SessionCommand::Function(_)))
        );
    }
    #[gpui::test]
    fn overview_refresh_uses_summary_and_preserves_cached_statistics_on_bad_reply(cx: &mut TestAppContext) {
        let (view,cx,mut peer)=setup(cx,false);
        fixture(&view,cx);
        while peer.commands.try_recv().is_ok() {}
        for (bundle,expected) in [("other.app",2),("fr.vinted",3)] {
            cx.update(|_,cx|view.update(cx,|view,cx| {
                view.refresh_environment_statistics(cx);
                assert_eq!(view.functions.selected.unwrap().id,"app-backup-overview");
                assert!(!view.function_editor_visible());
                view.apply_function_event(FunctionEvent::ForOperation {id:"app-backup-overview".into(),event:Box::new(FunctionEvent::State {task:32,record:serde_json::json!({
                    "operation_id":"overview-op","method":"backup-overview","status":"completed",
                    "result":{"format":"ShadowBackupOverview1","bundle_id":bundle,"backup_count":3,"phone_count":2,"rv_count":1,"total_size_bytes":4096,"latest_backup_at":null}
                })})},cx);
                assert_eq!(view.functions.environment.statistics.total,expected);
                assert!(!view.apps.backup_sync.as_ref().unwrap().running());
            }));
        }
        let commands:Vec<_>=std::iter::from_fn(||peer.commands.try_recv().ok().map(unscoped)).collect();
        assert_eq!(commands.len(),2);
        assert!(commands.iter().all(|command|matches!(command,SessionCommand::Function(FunctionCommand::Invoke{id,text}) if id=="app-backup-overview" && text=="App=fr.vinted")));
    }
    #[gpui::test]
    fn readonly_overview_does_not_dispatch_sync(cx: &mut TestAppContext) {
        let (view,cx,mut peer)=setup(cx,true);
        fixture(&view,cx);
        while peer.commands.try_recv().is_ok() {}
        cx.update(|window,cx|window.draw(cx).clear(cx));
        for selector in ["environment-refresh","environment-sync"] {
            let button=cx.debug_bounds(selector).unwrap();
            cx.simulate_click(button.center(),Modifiers::default());
        }
        assert!(peer.commands.try_recv().is_err());
    }
    #[gpui::test]
    fn background_app_list_does_not_replace_visible_environment(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        fixture(&view, cx);
        while peer.commands.try_recv().is_ok() {}
        cx.update(|window, cx| view.update(cx, |view, cx| {
            view.functions.selected = OPERATIONS.iter().find(|s| s.id == "app-list");
            view.functions.busy = true;
            view.functions.stash_panel();
            view.select_function(OPERATIONS.iter().find(|s| s.id == "app-edit").unwrap(), window, cx);
            let before = view.functions.environment.records.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
            view.apply_function_event(FunctionEvent::ForOperation { id:"app-list".into(), event:Box::new(FunctionEvent::State {task:32,record:serde_json::json!({
                "operation_id":"old-list","status":"completed","result":{"bundle_id":"fr.vinted","backups":[{"backup_id":"background-only"}]}
            })})}, cx);
            assert_eq!(view.functions.environment.records.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), before);
            assert_eq!(view.functions.selected.unwrap().id,"app-edit");
            assert!(view.functions.environment.open);
        }));
        assert!(peer.commands.try_recv().is_err());
    }
    #[gpui::test]
    fn completed_edit_refreshes_list_but_unknown_never_replays(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        fixture(&view, cx);
        while peer.commands.try_recv().map(unscoped).is_ok() {}
        cx.update(|window,cx|view.update(cx,|view,cx| {
            view.functions.selected=OPERATIONS.iter().find(|spec|spec.id=="app-edit");
            view.functions.busy=true;
            view.apply_function_event(FunctionEvent::State {task:32,record:serde_json::json!({"operation_id":"save-1","status":"completed","result":{}})},cx);
        }));
        assert!(
            matches!(peer.commands.try_recv().map(unscoped),Ok(SessionCommand::Function(FunctionCommand::Invoke{id,..})) if id=="app-backup-overview")
        );
        view.update(cx,|view,cx| {
            view.functions.selected=OPERATIONS.iter().find(|spec|spec.id=="app-edit");
            view.apply_function_event(FunctionEvent::State {task:32,record:serde_json::json!({"operation_id":"save-2","status":"completed","error":{"domain":"TVAppStateServices","code":3}})},cx);
            assert!(!view.functions.uncertain);
            assert_eq!(view.functions.selected.unwrap().id, "app-backup-overview");
        });
        assert!(
            matches!(peer.commands.try_recv().map(unscoped), Ok(SessionCommand::Function(FunctionCommand::Invoke { id, .. })) if id == "app-backup-overview")
        );
    }
    #[gpui::test]
    fn app_grid_returns_to_regular_functions_and_reopens_cleanly(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        fixture(&view, cx);
        while peer.commands.try_recv().map(unscoped).is_ok() {}
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.open_app_environment(None, window, cx);
                view.return_function_menu(window, cx);
                assert!(!view.functions.environment.open);
                assert!(view.functions.open);
                assert_eq!(view.functions.category, "Apple");
                view.apply_function_event(
                    FunctionEvent::AccountState(Ok(serde_json::json!({
                        "app_store":{"status":"not_signed_in","account":null}
                    }))),
                    cx,
                );
                view.select_function(&OPERATIONS[0], window, cx);
                assert_eq!(view.functions.selected.unwrap().task, 31);
                view.open_app_environment(None, window, cx);
                view.functions.open = false;
                view.toggle_functions(window, cx);
                assert!(!view.functions.environment.open);
                assert!(view.functions.selected.is_none());
            })
        });
        assert!(peer.commands.try_recv().map(unscoped).is_err());
    }
    #[gpui::test]
    fn backup_toolbar_exposes_statistics_refresh_and_explicit_sync(cx: &mut TestAppContext) {
        let (view, cx, mut peer) = setup(cx, false);
        fixture(&view, cx);
        while peer.commands.try_recv().is_ok() {}
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for selector in [
            "environment-launch",
            "environment-stop",
            "environment-status",
            "environment-save",
            "app-baseline",
            "app-describe",
        ] {
            assert!(
                cx.debug_bounds(selector).is_none(),
                "obsolete toolbar action {selector}"
            );
        }
        assert!(cx.debug_bounds("environment-sync").is_some());
        let refresh = cx.debug_bounds("environment-refresh").unwrap();
        cx.simulate_click(refresh.center(), Modifiers::default());
        view.read_with(cx,|view,_|assert!(!view.functions.environment.sync_accounts));
        assert!(std::iter::from_fn(||peer.commands.try_recv().map(unscoped).ok()).any(|cmd|matches!(cmd,SessionCommand::Function(FunctionCommand::Invoke{id,..}) if id=="app-backup-overview")));
    }
    #[test]
    fn record_identifiers_are_injected_and_cannot_be_overridden() {
        let spec = OPERATIONS
            .iter()
            .find(|spec| spec.id == "app-edit")
            .unwrap();
        let text = operation_text(
            spec,
            "com.example.app",
            Some("snapshot:opaque"),
            "工作账号 A----备用环境",
        );
        let operation = parse_operation(spec, &text).unwrap();
        assert_eq!(operation.params["backup_id"], "snapshot:opaque");
        assert!(
            parse_operation(
                spec,
                &operation_text(
                    spec,
                    "com.example.app",
                    Some("snapshot:opaque"),
                    "备份=snapshot:other"
                )
            )
            .is_err()
        );
    }
}
