//! Offline tasks execute on the host. This crate has no phone/session dependency.
pub mod agent;
pub mod assets;
mod auth_gate;
pub mod avatar;
pub mod chat;
pub mod data;
mod executor;
mod network;
pub mod notifications;
mod phone_auth;
pub mod photo_processing;
pub mod presentation;
pub mod proxy;
pub mod shop;
pub mod shop_ip;
pub mod shop_sync;
pub mod tasks;
#[cfg(test)]
mod tests;
mod vinted;
use rv_core::{StorePaths, workspace::*};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operation {
    Session,
    Inbox,
    NotificationStats,
    Notifications,
    Refresh,
    Products,
    Orders,
}
impl Operation {
    pub fn key(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Inbox => "inbox",
            Self::NotificationStats => "notification_stats",
            Self::Notifications => "notifications",
            Self::Refresh => "refresh",
            Self::Products => "products",
            Self::Orders => "orders",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "刷新资料",
            Self::Inbox => "查询消息",
            Self::NotificationStats => "查询未读数",
            Self::Notifications => "同步通知",
            Self::Refresh => "刷新令牌",
            Self::Products => "同步商品",
            Self::Orders => "同步订单",
        }
    }
}
/// Preserve whether a mutation reached the HTTP transport. Plain strings are
/// kept at legacy call sites; offer mutations consume this classification.
#[derive(Debug)]
enum HttpRequestFailure {
    NotSent(String),
    Unknown(String),
}
impl HttpRequestFailure {
    fn message(self) -> String {match self {Self::NotSent(message)|Self::Unknown(message)=>message,
        }}
}
impl From<String> for HttpRequestFailure {
    fn from(message:String)->Self {Self::NotSent(message)}
}
impl From<&str> for HttpRequestFailure {
    fn from(message:&str)->Self {Self::NotSent(message.into())}
}
const CONNECT_FAILURE: &str = "代理连接失败，请检查代理配置后重试";
pub struct RequestPlan {
    pub method: reqwest::Method,
    pub url: String,
    pub body: Option<String>,
}
pub trait BusinessStrategy: Send + Sync {
    /// Additional authoritative reads required before committing a complete list.
    fn detail_checks(&self, _: &rusqlite::Connection, _: &AppId, _: Operation, _: &Value,
    )
        -> Result<Vec<Box<dyn BusinessStrategy>>, String> { Ok(vec![]) }
    fn product_refresh(&self, _: &str) -> Result<Box<dyn BusinessStrategy>, String> {
        Err("此 App 尚未接入单商品刷新".into())
    }
    fn requires_proxy(&self) -> bool {
        false
    }
    fn request(&self, operation: Operation, auth: &AppAuth) -> Result<RequestPlan, String>;
    fn project(&self, operation: Operation, status: u16, response: &Value) -> Value;
    fn is_success(&self,_operation:Operation,status:u16,_result:&Value)->bool {
        (200..300).contains(&status)
    }
    fn image_urls(&self, _operation: Operation, _result: &Value) -> Vec<String> {
        vec![]
    }
    fn directions(&self, _: Operation) -> Vec<Option<&'static str>> {
        vec![None]
    }
    fn request_page(
        &self,
        operation: Operation,
        auth: &AppAuth,
        _: &AppInstance,
        _: u32,
        _: Option<&str>,
    ) -> Result<RequestPlan, String> {
        self.request(operation, auth)
    }
    fn collect_page(
        &self,
        _: Operation,
        response: Value,
        combined: &mut Value,
        _: u32,
        _: Option<&str>,
    ) -> Result<bool, String> {
        *combined = response;
        Ok(false)
    }
    fn task_result(&self, _: Operation, result: &Value) -> Value {
        result.clone()
    }
    fn persist(
        &self,
        _: &rusqlite::Connection,
        _: &AppId,
        _: Operation,
        _: &Value,
    ) -> Result<(), rv_core::StoreError> {
        Ok(())
    }
    fn read_previews(&self, _: &rusqlite::Connection, _: &[AppId],
    ) -> Result<std::collections::HashMap<AppId, data::BusinessRow>, rv_core::StoreError> {
        Ok(Default::default())
    }
    fn read_data(
        &self,
        _: &rusqlite::Connection,
        _: &AppId,
        _: data::Dataset,
        _: &str,
        _: usize,
    ) -> Result<data::BusinessPage, rv_core::StoreError> {
        Err(data::unsupported_data())
    }
}
pub fn strategy(bundle: &str) -> Option<Box<dyn BusinessStrategy>> {
    match bundle {
        "lt.manodrabuziai.fr" => Some(Box::new(vinted::Vinted)),
        _ => None,
    }
}
pub struct OfflineRunner {
    client: reqwest::Client,
    credentials: Option<(StorePaths,AppId)>,
    interactive: bool,
    // An explicit operation may include several reads/writes and follow-ups.
    // All derived runners share its already completed phone-token admission.
    prepared_for: Option<(std::path::PathBuf, AppId, TokenSource)>,
}
impl OfflineRunner {
    pub fn new(proxy: Option<&str>) -> Result<Self, String> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(40));
        if let Some(proxy) = proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| "代理配置无效")?);
        }
        Ok(Self {
            client: builder.build().map_err(|_| "无法初始化业务 HTTP 客户端")?,
            credentials: None,
            interactive: false,
            prepared_for: None,
        })
    }
    pub(crate) async fn prepare_interactive(
        mut self,
        paths: &StorePaths,
        id: &AppId,
    ) -> Result<Self, String> {
        let (_, source) = self.admit_operation(paths, id, true).await?;
        self.prepared_for = Some((paths.database.clone(), id.clone(), source));
        Ok(self)
    }
    async fn admit_operation(
        &self,
        paths: &StorePaths,
        id: &AppId,
        interactive: bool,
    ) -> Result<(AppAuth, TokenSource), String> {
        let prepared = self
            .prepared_for
            .as_ref()
            .filter(|(database, app, _)| database == &paths.database && app == id);
        let source = match prepared {
            Some((_, _, source)) => *source,
            None => WorkspaceStore::open(paths)
                .and_then(|store| store.token_source(id))
                .map_err(|e| e.to_string())?,
        };
        let check_source = || -> Result<(), String> {
            if WorkspaceStore::open(paths)
                .and_then(|store| store.token_source(id))
                .map_err(|e| e.to_string())?
                != source
            {
                return Err("Token 来源已改变，请重新操作；未发送业务请求".into());
            }
            Ok(())
        };
        check_source()?;
        let auth = auth_gate::admit(paths, id, interactive && prepared.is_none()).await?;
        check_source()?;
        Ok((auth, source))
    }
    pub fn run_blocking(
        &self,
        paths: &StorePaths,
        id: &AppId,
        operation: Operation,
    ) -> Result<(), String> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "无法启动任务执行器")?
            .block_on(self.run(paths, id, operation))
    }
    pub async fn run(
        &self,
        paths: &StorePaths,
        id: &AppId,
        operation: Operation,
    ) -> Result<(), String> {
        if operation == Operation::Inbox
            && chat::strategy(
                &WorkspaceStore::open(paths)
                    .map_err(|e| e.to_string())?
                    .load(id)
                    .map_err(|e| e.to_string())?
                    .bundle_id,
            )
            .is_some()
        {
            return self.chat(paths, id, chat::Action::Inbox).await;
        }
        let store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
        let app = store.load(id).map_err(|e| e.to_string())?;
        let plugin = strategy(&app.bundle_id).ok_or("此 App 尚未接入脱机任务")?;
        drop(store);
        self.run_with_strategy(paths,id,operation,plugin.as_ref()).await
    }
    async fn run_with_strategy(
        &self,
        paths: &StorePaths,
        id: &AppId,
        operation: Operation,
        plugin: &dyn BusinessStrategy,
    ) -> Result<(), String> {
        self.run_admitted(paths, id, operation, plugin, None).await
    }
    async fn run_admitted(
        &self,
        paths: &StorePaths,
        id: &AppId,
        operation: Operation,
        plugin: &dyn BusinessStrategy,
        queued: Option<&AppTask>,
    ) -> Result<(), String> {
        self.execute_business(paths,id,operation,plugin,queued).await.map(|_|())
    }
    async fn execute_business(
        &self,paths:&StorePaths,id:&AppId,operation:Operation,
        plugin:&dyn BusinessStrategy,queued:Option<&AppTask>,
    )->Result<Value,String> {
        let record_task=queued.is_some();
        let refresh_expected=if operation==Operation::Refresh {
            WorkspaceStore::open(paths).map_err(|e|e.to_string())?.auth(id).map_err(|e|e.to_string())?
        }else{None};
        let _refresh_guard=if operation==Operation::Refresh {Some(auth_gate::refresh_lock(paths,id).await?)} else {None};
        let admitted_source = if operation!=Operation::Refresh {
            self.admit_operation(paths,id, !record_task).await?.1
        } else {
            TokenSource::Rv
        };
        let _process_guard=executor::process_lock(paths,id,if operation==Operation::Refresh {"refresh"}else{"business"},
        ).await?;
        let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
        if operation==Operation::Refresh && store.token_source(id).map_err(|e|e.to_string())?!=rv_core::workspace::TokenSource::Rv {
            return Err("Token 由手机提供，RV 不刷新令牌".into());
        }
        let auth = store
            .request_auth(id)
            .map_err(|e| e.to_string())?
            .ok_or("缺少访问令牌，请先获取当前 Token")?;
        if let Some(expected)=refresh_expected {
            if expected.access_token!=auth.access_token || expected.refresh_token!=auth.refresh_token {
                return Err("账号凭据已更新，本次不重复刷新，请重新查询".into());
            }
        }
        let app = store.load(id).map_err(|e| e.to_string())?;
        // Validate prerequisites before creating a running task.
        let direction = plugin
            .directions(operation)
            .first()
            .copied()
            .ok_or("没有可执行的业务请求")?;
        plugin.request_page(operation, &auth, &app, 1, direction)?;
        drop(store);
        let (route, lease) = network::acquire_route(paths, id, &self.client, plugin.requires_proxy()).await?;
        // Waiting can outlive a credential rotation or an archive edit.
        let mut store = WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
        let auth = store
            .request_auth(id)
            .map_err(|e| e.to_string())?
            .ok_or("请先读取账号资料")?;
        let app = store.load(id).map_err(|e| e.to_string())?;
        if app.archived {
            return Err("账号已归档".into());
        }
        plugin.request_page(operation, &auth, &app, 1, direction)?;
        let runner = Self {
            client: route.client.clone(),
            credentials: Some((paths.clone(),id.clone())),
            interactive: !record_task,
            prepared_for: Some((paths.database.clone(), id.clone(), admitted_source)),
        };
        let task=if let Some(task)=queued {
            Some(store.claim_task_when(task,|db| {
                        tasks::admit_access_token(db,id.as_str(),Some(&task.id))
                    })
                .map_err(|e|e.to_string())?,
            )
        } else {
            if operation!=Operation::Refresh && auth.access_token_rejected() {
                return Err("访问令牌已失效，等待更新凭据".into());
            }
            None
        };
        drop(store);
        let budget = Duration::from_secs(queued.map_or(75, |task| u64::from(task.timeout_seconds)));
        let deadline = std::time::Instant::now() + budget;
        let mut checked_details: Vec<(Box<dyn BusinessStrategy>,Value)>=Vec::new();
        let exchange: Result<(u16, Value), String> = async {
            let (status, response) =
                tokio::time::timeout(budget, runner.collect(plugin, operation, &auth, &app))
                    .await
                    .unwrap_or_else(|_| Err("业务同步超时，结果未知".into()))?;
            if (200..300).contains(&status) {
                let result = plugin.project(operation, status, &response);
                let checks={
                    let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
                    store.business_read(|db| {
                            plugin.detail_checks(db,id,operation,&result).map_err(rv_core::StoreError::Invalid)
                        })
                        .map_err(|e|e.to_string())?
                };
                for check in checks {
                    route.validate_binding(paths,id)?;
                    {
                        let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
                        let current_source = store.token_source(id).map_err(|e| e.to_string())?;
                        if store.load(id).map_err(|e|e.to_string())?.archived
                            || current_source != admitted_source
                            || (record_task && current_source != TokenSource::Rv)
                        {
                            return Err("店铺已归档或 Token 来源变化，停止商品详情补查".into());
                        }
                        store.business_read(|db| {
                                tasks::admit_access_token(db,id.as_str(),queued.map(|t|t.id.as_str()),
                                )
                            })
                            .map_err(|e|e.to_string())?;
                    }
                    let (detail_status,detail_response)=tokio::time::timeout(
                        deadline.saturating_duration_since(std::time::Instant::now()),
                        runner.collect(check.as_ref(),operation,&auth,&app),
                    ).await.map_err(|_|"商品详情补查超时，未更新本轮商品状态")??;
                    let detail=check.project(operation,detail_status,&detail_response);
                    if !check.is_success(operation,detail_status,&detail) {
                        return Err(format!("商品详情补查失败：HTTP {detail_status}，未更新本轮商品状态"));
                    }
                    assets::cache_business_images_on_route(paths,id,check.image_urls(operation,&detail),deadline,&route,!record_task,
                    )
                        .await.map_err(|e|format!("图片缓存失败：{e}"))?;
                    checked_details.push((check,detail));
                }
                route.validate_binding(paths,id)?;
                assets::cache_business_images_on_route(
                    paths,
                    id,
                    plugin.image_urls(operation, &result),
                    deadline,
                    &route,
                    !record_task,
                )
                .await
                .map_err(|e| format!("图片缓存失败：{e}"))?;
            }
            Ok((status, response))
        }
        .await;
        drop(lease);
        let mut store = WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
        match exchange {
            Ok((status, response)) => {
                let mut rotated = None;
                if operation == Operation::Refresh && (200..300).contains(&status) {
                    let pair = response["access_token"]
                        .as_str()
                        .zip(response["refresh_token"].as_str())
                        .filter(|(a, r)| !a.is_empty() && !r.is_empty());
                    let Some((access, refresh)) = pair else {
                        if let Some(task)=&task {store.finish_task(task,"unknown",&json!({"error":"刷新回复未提供完整令牌对"}),
                                ).map_err(|e|e.to_string())?;}
                        return Err("刷新结果不完整，请核对凭据".into());
                    };
                    let mut updated = auth.clone();
                    // Expiry metadata belongs to the new token pair. An opaque
                    // replacement without a server expiry must remain unknown.
                    for key in [
                        "refresh_token_expires_at",
                        "refresh_token_expires_in",
                        "credentials_received_at",
                    ] {
                        updated.extra.remove(key);
                    }
                    updated.access_token = access.into();
                    updated.refresh_token = Some(refresh.into());
                    updated.expires_at = response["expires_at"].as_i64().or_else(|| {
                        response["expires_in"]
                            .as_i64()
                            .filter(|v| *v >= 0)
                            .and_then(|v| {
                                (std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs() as i64)
                                    .checked_add(v)
                            })
                    });
                    updated.extra.insert(
                        "credentials_received_at".into(),
                        json!(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs() as i64
                        ),
                    );
                    if let Some(fields) = response.as_object() {
                        for (key, value) in fields {
                            if !["access_token", "refresh_token", "headers", "expires_at"]
                                .contains(&key.as_str())
                            {
                                updated.extra.insert(key.clone(), value.clone());
                            }
                        }
                    }
                    rotated = Some(updated);
                }
                let result = plugin.project(operation, status, &response);
                let successful=plugin.is_success(operation,status,&result);
                let task_result = plugin.task_result(operation, &result);
                let mut projection = json!({});
                if operation != Operation::Refresh {
                    for key in [
                        "session_status",
                        "user_id",
                        "login",
                        "market",
                        "unread_count",
                        "notification_unread_count",
                        "shop",
                    ] {
                        if let Some(value) = result.get(key) {
                            projection[key] = value.clone();
                        }
                    }
                }
                if let Some(updated)=&rotated {
                    let adopted=match &task {
                        Some(task)=>store.complete_refresh_task(id,task,&task_result,&auth,updated,&projection,
                        ),
                        None=>store.complete_refresh_request(id,&auth,updated),
                    }.map_err(|e|e.to_string())?;
                    if adopted {auth_gate::finish_refresh(paths,id,&auth)?;}
                    return if adopted {Ok(task_result)} else {Err("Token 来源或凭据已改变，本次刷新结果未采用".into())};
                }
                let committed=if let Some(task)=&task {
                    if operation == Operation::Refresh && status == 400 && task_result["error_code"] == "invalid_grant" {
                        store.complete_invalid_refresh_task(id, task, &task_result, &auth).map(|_| ())
                    } else {
                    store.complete_task_with_policy(
                        id,task,if successful{"completed"}else{"failed"},
                        &task_result,rotated.as_ref(),Some(&projection),
                        TaskFinishPolicy{retryable:queued.is_some() && operation!=Operation::Refresh && (status==429 || status>=500),stop_on_failure:matches!(status,401|403),
                            },
                        |db| {
                            plugin.persist(db,id,operation,&result)?;
                            for (check,detail) in &checked_details {check.persist(db,id,operation,detail)?;}
                            Ok(())
                        },
                    )
                    }
                } else {
                    store.commit_business_data(id,&projection,|db| {
                        plugin.persist(db,id,operation,&result)?;
                        for (check,detail) in &checked_details {check.persist(db,id,operation,detail)?;}
                        Ok(())
                    })
                };
                if let Err(error)=committed {
                    tracing::error!(app_id=%id.as_str(),operation=%operation.key(),%error,"Business result persistence failed");
                    if let Some(task)=&task {let _=store.finish_task(task,"unknown",&json!({"error":"业务结果保存失败，请核对状态"}),
                        );}
                    return Err("业务结果保存失败，请核对状态".into());
                }
                if successful {
                    Ok(task_result)
                } else {
                    let message=task_result.get("error").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(||format!("业务接口返回 HTTP {status}"));
                    tracing::error!(app_id=%id.as_str(),task_id=task.as_deref().unwrap_or("manual"),operation=%operation.key(),http_status=status,error_code=task_result["error_code"].as_str().unwrap_or(""),error=%message,"Business request rejected");
                    Err(message)
                }
            }
            Err(message) => {
                let image_failure = message.starts_with("图片缓存失败：");
                let connect_failure = message.starts_with(CONNECT_FAILURE);
                let preflight_failure = message.starts_with("Token 由手机提供") || message.starts_with("账号凭据已更新");
                if let Some(task)=&task {store
                    .finish_task_with_policy(
                        task,
                        if image_failure || connect_failure || preflight_failure {
                            "failed"
                        } else {
                            "unknown"
                        },
                        &json!({"error":message,"not_sent":preflight_failure}),
                        TaskFinishPolicy {
                            retryable: queued.is_some() && !preflight_failure,
                            stop_on_failure: false,
                        },
                    )
                    .map_err(|e| e.to_string())?;}
                Err(message)
            }
        }
    }
    async fn collect(
        &self,
        plugin: &dyn BusinessStrategy,
        operation: Operation,
        auth: &AppAuth,
        app: &AppInstance,
    ) -> Result<(u16, Value), String> {
        let mut combined = Value::Null;
        for direction in plugin.directions(operation) {
            for page in 1..=200 {
                let plan = plugin.request_page(operation, auth, app, page, direction)?;
                let (status, response) = self.exchange(plan, auth, operation).await?;
                if status != 200 {
                    return Ok((status, response));
                }
                let more =
                    plugin.collect_page(operation, response, &mut combined, page, direction)?;
                if combined.to_string().len() > 8 * 1024 * 1024 {
                    return Err("业务同步数据超过单次限制".into());
                }
                if !more {
                    break;
                }
                if page == 200 {
                    return Err("业务分页超过限制，未提交不完整数据".into());
                }
            }
        }
        Ok((200, combined))
    }
    async fn send_authenticated(&self,request:reqwest::RequestBuilder,auth:&AppAuth,refresh:bool,
    )->Result<reqwest::Response,String> {
        self.send_authenticated_classified(request,auth,refresh).await.map_err(HttpRequestFailure::message)
    }
    async fn send_authenticated_classified(&self,request:reqwest::RequestBuilder,auth:&AppAuth,refresh:bool,
    )->Result<reqwest::Response,HttpRequestFailure> {
        self.send_authenticated_guarded(request,auth,refresh,None).await
    }
    async fn send_authenticated_guarded(&self,request:reqwest::RequestBuilder,auth:&AppAuth,refresh:bool,decision:Option<&str>,
    )->Result<reqwest::Response,HttpRequestFailure> {
        if refresh {
            if let Some((paths,id))=&self.credentials {
                let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
                if store.token_source(id).map_err(|e|e.to_string())? != TokenSource::Rv {
                    return Err("Token 由手机提供，RV 不刷新令牌".into());
                }
                let current=store.auth(id).map_err(|e|e.to_string())?.ok_or("缺少账号凭据")?;
                if current.access_token!=auth.access_token || current.refresh_token!=auth.refresh_token {
                    return Err("账号凭据已更新，本次不使用旧 refresh token，请重试".into());
                }
            }
        }
        let prepared = if !refresh {
            if let Some((paths,id))=&self.credentials {
                let store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
                if let Some((database, app, source)) = &self.prepared_for {
                    if database == &paths.database
                        && app == id
                        && store.token_source(id).map_err(|e| e.to_string())? != *source
                    {
                        return Err("Token 来源已改变，请重新操作；未发送业务请求".into());
                    }
                }
                let current=store.auth(id).map_err(|e|e.to_string())?.ok_or("缺少账号凭据")?;
                if current.access_token!=auth.access_token && !auth.access_token_expired_at(chrono::Utc::now().timestamp()) {
                    return Err("账号凭据已更新，请重试任务".into());
                }
                drop(store);
                Some(auth_gate::ready(paths,id).await.map_err(HttpRequestFailure::NotSent)?,
                )
            } else {
                if auth.access_token_expired_at(chrono::Utc::now().timestamp()) {return Err("访问令牌已过期，未发送业务请求".into());}
                None
            }
        } else {None};
        let effective_auth=prepared.as_ref().unwrap_or(auth);
        let (client,built)=request.build_split();
        let mut request=built.map_err(|error| {
            HttpRequestFailure::NotSent(self.http_error("unknown","unknown","build",auth,error))
        })?;
        if prepared.is_some() {
            use reqwest::header::{AUTHORIZATION,HeaderName,HeaderValue};
            request.headers_mut().insert(AUTHORIZATION,HeaderValue::from_str(&format!("Bearer {}",effective_auth.access_token)).map_err(|_|HttpRequestFailure::NotSent("访问令牌格式无效".into()))?,
            );
            for name in DEVICE_HEADER_NAMES {request.headers_mut().remove(*name);}
            for (name,value) in &effective_auth.headers {
                if DEVICE_HEADER_NAMES.contains(&name.as_str()) {
                    request.headers_mut().insert(HeaderName::from_bytes(name.as_bytes()).map_err(|_|HttpRequestFailure::NotSent("请求头名称无效".into()))?,HeaderValue::from_str(value).map_err(|_|HttpRequestFailure::NotSent("请求头内容无效".into()))?,
                    );
                }
            }
        }
        let auth=effective_auth;
        let method=request.method().to_string();
        let mut endpoint=request.url().clone();
        let _=endpoint.set_username("");let _=endpoint.set_password(None);endpoint.set_query(None);endpoint.set_fragment(None);
        let endpoint=endpoint.to_string();
        if let Some(decision)=decision {
            let (paths,id)=self.credentials.as_ref().ok_or_else(||HttpRequestFailure::NotSent("自动决策缺少店铺上下文".into()))?;
            chat::offer_rules::admit_wire(paths,id,decision).map_err(HttpRequestFailure::NotSent)?;
        }
        if refresh {if let Some((paths,id))=&self.credentials {auth_gate::reserve_refresh(paths,id,auth).map_err(HttpRequestFailure::NotSent)?;}}
        let response=client.execute(request).await.map_err(|error| {
            let not_sent=error.is_connect() || error.is_builder();
            if refresh && not_sent {if let Some((paths,id))=&self.credentials {let _=auth_gate::finish_refresh(paths,id,auth);}}
            let message=self.http_error(&method,&endpoint,"send",auth,error);
            if not_sent {HttpRequestFailure::NotSent(message)} else {HttpRequestFailure::Unknown(message)}
        })?;
        if refresh && response.status().is_client_error() && response.status()!=reqwest::StatusCode::REQUEST_TIMEOUT {
            if let Some((paths,id))=&self.credentials {auth_gate::finish_refresh(paths,id,auth).map_err(HttpRequestFailure::Unknown)?;}
        }
        if !refresh && response.status()==reqwest::StatusCode::UNAUTHORIZED {
            let record_rejection=|| -> Result<(),String> {
                if let Some((paths,id))=&self.credentials {
                    let mut store=WorkspaceStore::open(paths).map_err(|e|e.to_string())?;
                    if store.reject_access_token(id,&auth.access_token).map_err(|e|e.to_string())?
                        && matches!(store.token_source(id).map_err(|e|e.to_string())?,TokenSource::Rv) {
                        auth_gate::kick(paths,id)?;
                    }
                }
                Ok(())
            };
            record_rejection().map_err(HttpRequestFailure::Unknown)?;
        }
        Ok(response)
    }
    fn http_error(&self,method:&str,endpoint:&str,phase:&str,auth:&AppAuth,error:reqwest::Error,
    )->String {
        let timeout=error.is_timeout();
        let connect=error.is_connect();
        let prefix=if phase=="build" {"HTTP 请求构建失败，未发送"} else if connect {CONNECT_FAILURE} else if timeout {"HTTP 请求超时，结果未知"} else {"HTTP 请求失败，结果未知"};
        let error=error.without_url();
        let mut detail=error.to_string();
        let mut source=std::error::Error::source(&error);
        while let Some(cause)=source {
            let text=cause.to_string();
            if !text.is_empty() && !detail.ends_with(&text) {detail.push_str("；");detail.push_str(&text);}
            source=cause.source();
        }
        detail=redact_http_detail(detail,auth);
        let app_id=self.credentials.as_ref().map(|(_,id)|id.as_str());
        tracing::error!(app_id,method,endpoint,phase,timeout,connect,error=%detail,"HTTP transport failed");
        format!("{prefix}（{method} {endpoint}；{detail}）")
    }
    async fn exchange(
        &self,
        plan: RequestPlan,
        auth: &AppAuth,
        operation: Operation,
    ) -> Result<(u16, Value), String> {
        let method = plan.method.to_string();
        let mut request = self
            .client
            .request(plan.method, plan.url);
        request = device_headers(request, auth);
        if let Some(body) = plan.body {
            request = request
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(body);
        }
        if operation != Operation::Refresh {
            request = request.bearer_auth(&auth.access_token);
        }
        let mut response = self.send_authenticated(request,auth,operation==Operation::Refresh).await?;
        let status = response.status().as_u16();
        let content_type = response.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            .filter(|value| {
                !value.is_empty() && value.len() <= 64
                && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/+.-".contains(&byte))
            })
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| "未提供或无效".into());
        let mut endpoint=response.url().clone();
        let _=endpoint.set_username("");let _=endpoint.set_password(None);endpoint.set_query(None);endpoint.set_fragment(None);
        let endpoint=endpoint.to_string();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error|self.http_error("response",&endpoint,"body",auth,error))?
        {
            if body.len() + chunk.len() > 1024 * 1024 {
                return Err("业务回复超过限制".into());
            }
            body.extend_from_slice(&chunk);
        }
        let json: Value = serde_json::from_slice(&body).map_err(|_| {
            let prefix = String::from_utf8_lossy(&body[..body.len().min(128)]).trim_start().to_ascii_lowercase();
            let kind = if body.iter().all(u8::is_ascii_whitespace) {
                "空回复"
            } else if content_type == "text/html" || prefix.starts_with("<!doctype html") || prefix.starts_with("<html") {
                "HTML 页面"
            } else if content_type == "application/json" || content_type.ends_with("+json") {
                "无效 JSON"
            } else {
                "非 JSON 内容"
            };
            // Never log response bodies: error pages can echo credentials or account data.
            let endpoint = redact_http_detail(endpoint.clone(), auth);
            let content_type = redact_http_detail(content_type.clone(), auth);
            let app_id = self.credentials.as_ref().map(|(_, id)| id.as_str());
            tracing::error!(app_id, operation=operation.key(), %method, %endpoint, status,
                %content_type, response_kind=kind, body_bytes=body.len(), "HTTP response is not JSON");
            format!("业务接口返回{kind}，无法解析为 JSON（HTTP {status}；{method} {endpoint}；Content-Type: {content_type}；{} 字节）", body.len())
        })?;
        // Error summaries may quote submitted credentials. Remove known token
        // values before projecting, persisting, displaying or logging errors.
        let json=if status>=400 {
            fn scrub(value:&mut Value,auth:&AppAuth) {
                match value {
                    Value::String(text)=>{
                        if !auth.access_token.is_empty(){*text=text.replace(&auth.access_token,"[redacted]");}
                        if let Some(token)=auth.refresh_token.as_deref().filter(|t|!t.is_empty()){*text=text.replace(token,"[redacted]");}
                    }
                    Value::Array(items)=> {
                        for item in items {scrub(item,auth);}
                    }
                    Value::Object(fields)=> {
                        for (_,value) in fields {scrub(value,auth);}
                    }
                    _=>{}
                }
            }
            let mut value=json;scrub(&mut value,auth);value
        }else{json};
        Ok((status, json))
    }
}

const DEVICE_HEADER_NAMES: &[&str] = &[
            "X-Session-Id",
            "Locale",
            "Accept-Language",
            "X-Anon-Id",
            "X-V-Udt",
            "X-Device-UUID",
            "User-Agent",
            "Short-Bundle-Version",
            "X-ICloud-Identifier",
            "X-Device-Model",
            "X-App-Version",
        ];
pub(crate) fn device_headers(
    mut request: reqwest::RequestBuilder,
    auth: &AppAuth,
) -> reqwest::RequestBuilder {
    request = request.header("Accept", "*/*")
        .header("Accept-Encoding", "gzip, deflate, br");
    for (key, value) in &auth.headers {
        if DEVICE_HEADER_NAMES
        .contains(&key.as_str())
        {
            request = request.header(key, value);
        }
    }
    request
}

fn redact_http_detail(mut detail:String,auth:&AppAuth)->String {
    for value in std::iter::once(auth.access_token.as_str()).chain(auth.refresh_token.as_deref()) {
        if !value.is_empty(){detail=detail.replace(value,"[redacted]");}
    }
    // Source errors can include URLs. Exclude URL credentials and query strings.
    let mut start=0;
    while let Some(offset)=detail[start..].find("://") {
        let scheme_end=start+offset+3;
        let end=detail[scheme_end..].find(|c:char|c.is_whitespace() || matches!(c,'\''|'"'|')'|']')).map(|n|scheme_end+n).unwrap_or(detail.len());
        let mut url=detail[scheme_end..end].to_string();
        let authority_end=url.find('/').unwrap_or(url.len());
        if let Some(at)=url[..authority_end].rfind('@'){url.replace_range(..=at,"[redacted]@");}
        if let Some(query)=url.find(['?','#']){url.truncate(query);url.push_str("?[redacted]");}
        detail.replace_range(scheme_end..end,&url);start=scheme_end+url.len();
    }
    detail
}
