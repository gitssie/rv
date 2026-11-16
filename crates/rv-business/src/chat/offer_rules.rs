//! Message-driven offer decisions. Only the existing offer submission path writes remotely.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use rv_core::{
    StoreError, StorePaths,
    workspace::{AppId, WorkspaceStore},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Threshold {
    Ratio(u16),
    Amount(i64),
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Rule {
    pub enabled: bool,
    pub accept: Option<Threshold>,
    pub reject: Option<Threshold>,
    pub currency: Option<String>,
}
impl Threshold {
    pub fn display(&self) -> String {
        match self {
            Self::Ratio(bps) => format!("{}%", decimal(i64::from(*bps))),
            Self::Amount(amount) => decimal(*amount),
        }
    }
    fn amount(&self, listing: i64) -> Option<i64> {
        match self {
            Self::Amount(value) => Some(*value),
            Self::Ratio(bps) => listing
                .checked_mul(i64::from(*bps))?
                .checked_add(9999)
                .map(|v| v / 10000),
        }
    }
}
pub fn decimal(minor: i64) -> String {
    format!("{}.{:02}", minor / 100, minor % 100)
}
pub fn minor(text: &str) -> Result<i64, String> {
    let normalized = super::normalize_offer_amount(text)?;
    let (whole, fraction) = normalized.split_once('.').unwrap_or((&normalized, ""));
    let whole = whole.parse::<i64>().map_err(|_| "金额过大")?;
    let fraction = format!("{fraction:0<2}")
        .parse::<i64>()
        .map_err(|_| "金额格式无效")?;
    whole
        .checked_mul(100)
        .and_then(|v| v.checked_add(fraction))
        .filter(|v| *v > 0)
        .ok_or_else(|| "金额必须大于零".into())
}
pub fn parse_threshold(text: &str) -> Result<Option<Threshold>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if let Some(percent) = text.strip_suffix('%') {
        let bps = minor(percent)?;
        if bps > 10000 {
            return Err("百分比须大于0且不超过100%".into());
        }
        Ok(Some(Threshold::Ratio(bps as u16)))
    } else {
        Ok(Some(Threshold::Amount(minor(text)?)))
    }
}
fn validate(rule: &Rule) -> Result<(), String> {
    if rule.enabled && rule.accept.is_none() && rule.reject.is_none() {
        return Err("请至少填写一项规则".into());
    }
    for threshold in [&rule.accept, &rule.reject].into_iter().flatten() {
        match threshold {
            Threshold::Ratio(bps) if *bps == 0 || *bps > 10000 => {
                return Err("百分比须大于0且不超过100%".into());
            }
            Threshold::Amount(amount) if *amount <= 0 => return Err("金额必须大于零".into()),
            _ => {}
        }
    }
    if [&rule.accept, &rule.reject]
        .into_iter()
        .flatten()
        .any(|v| matches!(v, Threshold::Amount(_)))
        && !rule.currency.as_deref().is_some_and(supported_currency)
    {
        return Err("固定金额需要填写支持的币种，如 EUR".into());
    }
    match (&rule.accept, &rule.reject) {
        (Some(Threshold::Ratio(a)), Some(Threshold::Ratio(r))) if r > a => {
            return Err("拒绝边界不能高于同意边界".into());
        }
        (Some(Threshold::Amount(a)), Some(Threshold::Amount(r))) if r > a => {
            return Err("拒绝边界不能高于同意边界".into());
        }
        _ => {}
    }
    Ok(())
}
fn supported_currency(value: &str) -> bool {
    matches!(
        value,
        "EUR" | "GBP" | "USD" | "PLN" | "SEK" | "DKK" | "NOK" | "CZK" | "RON" | "HUF"
    )
}
pub(super) fn migrate_global(db: &Connection) -> Result<(), StoreError> {
    // Never promote an old shop rule into a global rule affecting other accounts.
    db.execute_batch("UPDATE offer_decisions SET status='cancelled' WHERE status='pending' AND rule_id IN (SELECT id FROM offer_rules WHERE product_id='');
        CREATE TABLE offer_rules_next (
            id TEXT PRIMARY KEY,app_id TEXT REFERENCES app_instances(id) ON DELETE CASCADE,
            product_id TEXT NOT NULL DEFAULT '',enabled INTEGER NOT NULL,version INTEGER NOT NULL,
            use_default INTEGER NOT NULL DEFAULT 0,config TEXT NOT NULL,effective_at INTEGER NOT NULL,updated_at INTEGER NOT NULL,
            UNIQUE(app_id,product_id),CHECK ((app_id IS NULL AND product_id='') OR (app_id IS NOT NULL AND product_id!=''))
        );
        INSERT INTO offer_rules_next SELECT id,app_id,product_id,enabled,version,use_default,config,effective_at,updated_at FROM offer_rules WHERE product_id!='';
        DROP TABLE offer_rules;ALTER TABLE offer_rules_next RENAME TO offer_rules;
        CREATE UNIQUE INDEX offer_one_global_rule ON offer_rules((1)) WHERE app_id IS NULL;")?;
    Ok(())
}
pub fn load_global(paths: &StorePaths) -> Result<Rule, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_transaction(|db| {
            super::repository::schema(db)?;
            let config: Option<String> = db
                .query_row(
                    "SELECT config FROM offer_rules WHERE app_id IS NULL",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            config
                .map(|s| serde_json::from_str(&s).map_err(Into::into))
                .unwrap_or_else(|| Ok(Rule::default()))
        })
        .map_err(|e| e.to_string())
}
pub fn save_global(paths: &StorePaths, rule: &Rule) -> Result<(), String> {
    validate(rule)?;
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{
        super::repository::schema(db)?;
        let now=super::service::now();
        db.execute("INSERT INTO offer_rules(id,app_id,product_id,enabled,version,config,effective_at,updated_at) VALUES('global',NULL,'',?1,1,?2,?3,?3) ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled,version=offer_rules.version+1,config=excluded.config,effective_at=excluded.effective_at,updated_at=excluded.updated_at",params![rule.enabled,serde_json::to_string(rule)?,now])?;
        db.execute("UPDATE offer_decisions SET status='cancelled',updated_at=?1 WHERE rule_id='global' AND status='pending'",[now])?;
        Ok(())
    }).map_err(|e|e.to_string())
}
pub fn follows_global(paths: &StorePaths, app: &AppId, product: &str) -> Result<bool, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{
        super::repository::schema(db)?;
        let custom:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM offer_rules WHERE app_id=?1 AND product_id=?2 AND use_default=0)",params![app.as_str(),product],|r|r.get(0))?;
        Ok(!custom)
    }).map_err(|e|e.to_string())
}
fn ownership(db: &Connection, app: &AppId) -> Result<(), StoreError> {
    let archived: bool = db.query_row(
        "SELECT archived FROM app_instances WHERE id=?1",
        [app.as_str()],
        |r| r.get(0),
    )?;
    if archived
        || WorkspaceStore::token_source_in(db, app.as_str())? != rv_core::workspace::TokenSource::Rv
    {
        return Err(StoreError::Invalid("店铺未由 RV 控制".into()));
    }
    Ok(())
}
pub fn load(paths: &StorePaths, app: &AppId, product: Option<&str>) -> Result<Rule, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store
        .business_transaction(|db| {
            super::repository::schema(db)?;
            let config: Option<String> = db
                .query_row(
                    "SELECT config FROM offer_rules WHERE ((app_id=?1 AND product_id=?2 AND product_id!='') OR app_id IS NULL) AND use_default=0 ORDER BY (app_id IS NOT NULL) DESC LIMIT 1",
                    params![app.as_str(), product.unwrap_or("")],
                    |r| r.get(0),
                )
                .optional()?;
            config
                .map(|s| serde_json::from_str(&s).map_err(Into::into))
                .unwrap_or_else(|| Ok(Rule::default()))
        })
        .map_err(|e| e.to_string())
}
pub fn save(
    paths: &StorePaths,
    app: &AppId,
    product: Option<&str>,
    rule: &Rule,
) -> Result<(), String> {
    if product.is_none() {
        return save_global(paths, rule);
    }
    validate(rule)?;
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{
        super::repository::schema(db)?;
        ownership(db,app)?;
        let now=super::service::now();
        db.execute("INSERT INTO offer_rules(id,app_id,product_id,enabled,version,config,effective_at,updated_at) VALUES(?1,?2,?3,?4,1,?5,?6,?6) ON CONFLICT(app_id,product_id) DO UPDATE SET use_default=0,enabled=excluded.enabled,version=offer_rules.version+1,config=excluded.config,effective_at=excluded.effective_at,updated_at=excluded.updated_at",params![Uuid::new_v4().to_string(),app.as_str(),product.unwrap_or(""),rule.enabled,serde_json::to_string(rule)?,now])?;
        // Cancel frozen unsent decisions. A new rule never replays old quotes.
        db.execute("UPDATE offer_decisions SET status='cancelled',updated_at=?3 WHERE app_id=?1 AND status='pending' AND (rule_id=(SELECT id FROM offer_rules WHERE app_id=?1 AND product_id=?2) OR (?2!='' AND json_extract(snapshot,'$.product_id')=?2))",params![app.as_str(),product.unwrap_or(""),now])?;
        Ok(())
    }).map_err(|e|e.to_string())
}
pub fn remove_override(paths: &StorePaths, app: &AppId, product: &str) -> Result<(), String> {
    if product.is_empty() {
        return Err("缺少商品 ID".into());
    }
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{
        super::repository::schema(db)?;ownership(db,app)?;
        db.execute("UPDATE offer_decisions SET status='cancelled',updated_at=?3 WHERE app_id=?1 AND status='pending' AND (rule_id=(SELECT id FROM offer_rules WHERE app_id=?1 AND product_id=?2) OR (?2!='' AND json_extract(snapshot,'$.product_id')=?2))",params![app.as_str(),product,super::service::now()])?;
        db.execute("INSERT INTO offer_rules(id,app_id,product_id,enabled,version,config,effective_at,updated_at,use_default) VALUES(?1,?2,?3,0,1,?4,?5,?5,1) ON CONFLICT(app_id,product_id) DO UPDATE SET use_default=1,enabled=0,version=offer_rules.version+1,effective_at=excluded.effective_at,updated_at=excluded.updated_at",params![Uuid::new_v4().to_string(),app.as_str(),product,serde_json::to_string(&Rule::default())?,super::service::now()])?;
        Ok(())
    }).map_err(|e|e.to_string())
}
fn price(value: &Value) -> Option<(i64, String)> {
    let amount = match &value["amount"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let currency = value["currency_code"].as_str()?;
    if !supported_currency(currency) {
        return None;
    }
    Some((minor(&amount).ok()?, currency.to_string()))
}
fn evaluate(
    rule: &Rule,
    offer: i64,
    listing: Option<i64>,
    currency: &str,
) -> (String, String, Option<i64>, Option<i64>) {
    let skip = |reason: &str| ("skip".into(), reason.into(), None, None);
    if rule.currency.as_deref().is_some_and(|c| c != currency) {
        return skip("币种不匹配");
    }
    let needs_listing = [&rule.accept, &rule.reject]
        .into_iter()
        .flatten()
        .any(|t| matches!(t, Threshold::Ratio(_)));
    if needs_listing && listing.is_none() {
        return skip("缺少商品原价");
    }
    let accept = rule
        .accept
        .as_ref()
        .and_then(|t| t.amount(listing.unwrap_or(0)));
    let reject = rule
        .reject
        .as_ref()
        .and_then(|t| t.amount(listing.unwrap_or(0)));
    if rule.accept.is_some() && accept.is_none() || rule.reject.is_some() && reject.is_none() {
        return skip("金额超出范围");
    }
    if accept.zip(reject).is_some_and(|(a, r)| r > a) {
        return skip("规则边界重叠");
    }
    let (decision, reason) = if accept.is_some_and(|a| offer >= a) {
        ("accept", "报价达到同意边界")
    } else if reject.is_some_and(|r| offer < r) {
        ("reject", "报价低于拒绝边界")
    } else {
        ("skip", "报价位于保留区间")
    };
    (decision.into(), reason.into(), accept, reject)
}
/// Called inside the message transaction. Repeated fetches cannot create another decision.
pub(super) fn observe(
    db: &Connection,
    app: &AppId,
    key: &str,
    batch: &DetailBatch,
) -> Result<(), StoreError> {
    let conversation = &batch.conversation;
    let product = if conversation.items.len() == 1 {
        conversation.items.first()
    } else {
        None
    };
    let mut selected:Option<(String,i64,String,i64,bool,bool)>=db.query_row("SELECT id,version,config,effective_at,enabled,use_default FROM offer_rules WHERE (app_id=?1 AND product_id=?2 AND product_id!='') OR app_id IS NULL ORDER BY (app_id IS NOT NULL) DESC LIMIT 1",params![app.as_str(),product.map(|p|p.remote_id.as_str()).unwrap_or("")],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    if let Some((_, _, _, inherited_at, _, true)) = &selected {
        let inherited_at = *inherited_at;
        selected=db.query_row("SELECT id,version,config,MAX(effective_at,?1),enabled,use_default FROM offer_rules WHERE app_id IS NULL",params![inherited_at],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    }
    let Some((rule_id, version, config, effective_at, true, false)) = selected else {
        return Ok(());
    };
    let rule: Rule = serde_json::from_str(&config)?;
    for message in &batch.messages {
        if message.created_at <= effective_at {
            continue;
        }
        let Some(details) = super::offer_details(message, conversation) else {
            continue;
        };
        if !details.actions.contains(&OfferAction::Accept) {
            continue;
        }
        let entity = &message.payload["data"]["entity"];
        let Some(offer_id) = entity["offer_request_id"]
            .as_u64()
            .filter(|v| *v > 0)
            .map(|v| v.to_string())
            .or_else(|| {
                entity["offer_request_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        else {
            continue;
        };
        let Some(remote) =
            super::identity::entity_id(&message.payload).map_err(StoreError::Invalid)?
        else {
            continue;
        };
        let local: String = db.query_row(
            "SELECT id FROM chat_messages WHERE conversation_id=?1 AND remote_id=?2",
            params![key, remote],
            |r| r.get(0),
        )?;
        let offered = price(&entity["price"]);
        let listing = product.and_then(|p| price(&p.payload["price"]));
        let (decision, reason, accept, reject) = if product.is_none() {
            ("skip".into(), "仅处理单件商品报价".into(), None, None)
        } else if let Some((offer, currency)) = &offered {
            let original = listing
                .as_ref()
                .filter(|(_, c)| c == currency)
                .map(|(n, _)| *n);
            evaluate(&rule, *offer, original, currency)
        } else {
            ("skip".into(), "报价金额或币种不支持".into(), None, None)
        };
        let snapshot = json!({"rule":rule,"rule_version":version,"product_id":product.map(|p|&p.remote_id),"product_title":product.map(|p|&p.title),"image_url":product.and_then(|p|p.image.as_ref().map(|i|&i.url)),"shop":conversation.account,"buyer":conversation.title,"transaction_id":entity["transaction_id"],"offer_request_id":offer_id,"quote_created_at":message.created_at,"offer_minor":offered.as_ref().map(|(n,_)|n),"currency":offered.as_ref().map(|(_,c)|c),"listing_minor":listing.as_ref().map(|(n,_)|n),"accept_minor":accept,"reject_minor":reject});
        let now = super::service::now();
        db.execute("INSERT OR IGNORE INTO offer_decisions(id,app_id,conversation_id,remote_message_id,message_id,offer_request_id,rule_id,rule_version,snapshot,decision,reason,status,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?13)",params![Uuid::new_v4().to_string(),app.as_str(),key,remote,local,offer_id,rule_id,version,snapshot.to_string(),decision,reason,if decision=="skip" {"skipped"} else {"pending"},now])?;
    }
    Ok(())
}
#[derive(Clone, Debug)]
pub struct Decision {
    pub id: String,
    pub app_id: AppId,
    pub conversation_id: String,
    pub message_id: String,
    pub decision: String,
    pub reason: String,
    pub status: String,
    pub created_at: i64,
    pub snapshot: Value,
    pub timeline: Vec<String>,
    pub image_path: Option<std::path::PathBuf>,
}
pub fn decisions(paths: &StorePaths, query: &str) -> Result<Vec<Decision>, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{
        super::repository::schema(db)?;
        let mut q=db.prepare("SELECT d.id,d.app_id,d.conversation_id,d.message_id,d.decision,d.reason,CASE WHEN a.decision_id=d.id AND ((d.decision='accept' AND json_extract(m.data,'$.payload.data.entity.status')=20) OR (d.decision='reject' AND json_extract(m.data,'$.payload.data.entity.status')=30)) THEN 'confirmed' WHEN a.decision_id=d.id THEN a.status ELSE d.status END,d.created_at,d.snapshot FROM offer_decisions d LEFT JOIN chat_offer_actions a ON a.conversation_id=d.conversation_id AND a.remote_message_id=d.remote_message_id LEFT JOIN chat_messages m ON m.id=d.message_id ORDER BY d.created_at DESC,d.rowid DESC LIMIT 500")?;
        let rows=q.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,i64>(7)?,r.get::<_,String>(8)?)))?.collect::<Result<Vec<_>,_>>()?;
        let mut result=Vec::new();
        for (id,app,key,message,decision,reason,status,created_at,data) in rows {
            if !format!("{data} {decision} {reason} {status}").to_lowercase().contains(&query.to_lowercase()) {continue;}
            let mut q=db.prepare("SELECT kind,outcome,detail FROM offer_action_attempts WHERE decision_id=?1 ORDER BY created_at,rowid")?;
            let timeline=q.query_map([&id],|r|Ok(format!("{} · {} {}",r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))?.collect::<Result<Vec<_>,_>>()?;
            let snapshot:Value=serde_json::from_str(&data)?;
            let image_path=snapshot["image_url"].as_str().and_then(|url|crate::assets::cached(paths,url));
            result.push(Decision{id,app_id:AppId::from_idfv(&app)?,conversation_id:key,message_id:message,decision,reason,status,created_at,snapshot,timeline,image_path});
        } Ok(result)
    }).map_err(|e|e.to_string())
}
/// Existing scheduler drains durable message triggers; this does not create polling tasks.
pub(crate) fn resume(paths: &StorePaths) -> Result<(), String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    let recover=store.business_transaction(|db|{
        super::repository::schema(db)?;
        let mut q=db.prepare("SELECT DISTINCT d.app_id,d.conversation_id FROM offer_decisions d JOIN chat_offer_actions a ON a.decision_id=d.id WHERE a.status IN ('unknown','running','submitted') LIMIT 128")?;
        Ok(q.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<Result<Vec<_>,_>>()?)
    }).map_err(|e|e.to_string())?;
    for (app, key) in recover {
        if let Ok(app) = AppId::from_idfv(&app) {
            let _ = super::offers::start_auto_recovery(paths, &app, &key);
        }
    }
    Ok(())
}
pub(crate) fn pending_apps(paths: &StorePaths) -> Result<Vec<AppId>, String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{
        super::repository::schema(db)?;
        // Unreserved interrupted work is cancelled; reserved writes are never replayed.
        db.execute("UPDATE offer_decisions SET status=CASE WHEN EXISTS(SELECT 1 FROM chat_offer_actions a WHERE a.decision_id=offer_decisions.id) THEN 'unknown' ELSE 'cancelled' END WHERE status='running' AND updated_at<?1",[super::service::now()-240])?;
        let mut q=db.prepare("SELECT DISTINCT app_id FROM offer_decisions WHERE status='pending' LIMIT 32")?;
        let ids=q.query_map([],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
        ids.into_iter().map(|id|AppId::from_idfv(&id)).collect()
    }).map_err(|e|e.to_string())
}
pub(crate) fn admit_wire(paths: &StorePaths, app: &AppId, id: &str) -> Result<(), String> {
    WorkspaceStore::open(paths)
        .and_then(|store| {
            store.business_read(|db| {
                super::offers::writable_in(db, app)?;
                let owned: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM offer_decisions WHERE id=?1 AND app_id=?2)",
                    params![id, app.as_str()],
                    |r| r.get(0),
                )?;
                if !owned {
                    return Err(StoreError::Conflict);
                }
                admit(db, id)
            })
        })
        .map_err(|e| e.to_string())
}
pub(super) fn admit(db: &Connection, id: &str) -> Result<(), StoreError> {
    let valid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM offer_decisions d JOIN offer_rules r ON r.id=d.rule_id WHERE d.id=?1 AND d.status='running' AND r.enabled=1 AND r.version=d.rule_version AND r.use_default=0 AND (r.app_id IS NULL OR r.app_id=d.app_id) AND (r.product_id!='' OR NOT EXISTS(SELECT 1 FROM offer_rules override WHERE override.app_id=d.app_id AND override.product_id=json_extract(d.snapshot,'$.product_id') AND (override.use_default=0 OR override.effective_at>=COALESCE((SELECT created_at FROM chat_messages WHERE id=d.message_id),9223372036854775807)))))",[id],|r|r.get(0))?;
    if valid {
        Ok(())
    } else {
        Err(StoreError::Invalid("自动规则已停用或更新".into()))
    }
}
pub(crate) async fn dispatch(paths: &StorePaths, app: &AppId) -> Result<(), String> {
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    let next=store.business_transaction(|db|{
        let row:Option<(String,String,String,String)>=db.query_row("SELECT id,conversation_id,message_id,decision FROM offer_decisions WHERE app_id=?1 AND status='pending' ORDER BY created_at,rowid LIMIT 1",[app.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if let Some((id,_,_,_))=&row {
            let admitted=ownership(db,app).and_then(|_|{
                db.execute("UPDATE offer_decisions SET status='running',updated_at=?2 WHERE id=?1 AND status='pending'",params![id,super::service::now()])?;
                admit(db,id)
            });
            if admitted.is_err() {
                db.execute("UPDATE offer_decisions SET status='cancelled',updated_at=?2 WHERE id=?1",params![id,super::service::now()])?;
                return Ok(None);
            }
        } Ok(row)
    }).map_err(|e|e.to_string())?;
    let Some((id, key, message, decision)) = next else {
        return Ok(());
    };
    let result = super::offers::apply_rule(
        paths.clone(),
        app.clone(),
        key.clone(),
        message,
        if decision == "accept" {
            OfferMutation::Accept
        } else {
            OfferMutation::Reject
        },
        id.clone(),
    )
    .await;
    store.business_transaction(|db|{
        let action:Option<String>=db.query_row("SELECT a.status FROM chat_offer_actions a JOIN offer_decisions d ON d.conversation_id=a.conversation_id AND d.remote_message_id=a.remote_message_id WHERE d.id=?1 AND a.decision_id=d.id",[&id],|r|r.get(0)).optional()?;
        let status=action.unwrap_or_else(||if result.is_ok(){"submitted".into()}else{"failed".into()});
        db.execute("UPDATE offer_decisions SET status=?2,updated_at=?3 WHERE id=?1",params![id,status,super::service::now()])?;
        // Details use local categories only; HTTP strings may contain private data.
        let detail=match &result {
            Ok(OfferSubmission::Recovering)=>"正在后台核对结果",
            Ok(OfferSubmission::Submitted)=>"平台已接受请求",
            Err(error) if error.contains("规则")=>"规则已停用或更新，未发送",
            Err(error) if error.contains("手机") || error.contains("归档")=>"店铺已不可操作",
            Err(error) if error.contains("令牌") || error.contains("Token") || error.contains("凭据")=>"凭据检查未通过",
            Err(error) if error.contains("出价") || error.contains("消息")=>"报价状态或提交条件未通过",
            Err(_) if status=="unknown"=>"请求结果未知，未重新发送",
            Err(_)=>"请求未成功，请打开会话查看当前状态",
        };
        db.execute("INSERT INTO offer_action_attempts VALUES(?1,?2,'提交',?3,?4,?5)",params![Uuid::new_v4().to_string(),id,status,detail,super::service::now()])?;
        Ok(())
    }).map_err(|e|e.to_string())?;
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_money_and_threshold_boundaries() {
        assert_eq!(minor("185.05").unwrap(), 18505);
        assert!(minor("1.001").is_err());
        let rule = Rule {
            enabled: true,
            accept: Some(Threshold::Ratio(9000)),
            reject: Some(Threshold::Ratio(7000)),
            currency: None,
        };
        assert_eq!(evaluate(&rule, 18000, Some(20000), "EUR").0, "accept");
        assert_eq!(evaluate(&rule, 13999, Some(20000), "EUR").0, "reject");
        assert_eq!(evaluate(&rule, 14000, Some(20000), "EUR").0, "skip");
        assert_eq!(Threshold::Ratio(9000).amount(101), Some(91));
        assert_eq!(evaluate(&rule, 100, None, "EUR").0, "skip");
    }
    #[test]
    fn invalid_rules_and_currency_do_not_execute() {
        let rule = Rule {
            enabled: true,
            accept: Some(Threshold::Amount(100)),
            reject: Some(Threshold::Amount(200)),
            currency: Some("EUR".into()),
        };
        assert!(validate(&rule).is_err());
        assert_eq!(evaluate(&rule, 300, Some(500), "GBP").0, "skip");
        assert!(
            validate(&Rule {
                enabled: true,
                ..Default::default()
            })
            .is_err()
        );
    }
    fn batch(store: &WorkspaceStore, id: &AppId) -> DetailBatch {
        use super::super::tests::{REMOTE, detail};
        let mut value = detail();
        value["data"] = json!({"current_user_side":"seller","transaction_id":"1001","inventory_items":[{"id":99,"title":"Bag","price":{"amount":"200.00","currency_code":"EUR"}}]});
        value["messages"][0]["sender_id"] = json!(456);
        value["messages"][0]["message_type"] = json!("legacy_offer_request");
        value["messages"][0]["data"] = json!({"id":42,"entity":{"offer_request_id":42,"transaction_id":1001,"status":10,"current":true,"price_label":"185 EUR","price":{"amount":"185.00","currency_code":"EUR"}}});
        let mut batch = super::super::vinted::VintedChat
            .parse_detail(&store.load(id).unwrap(), REMOTE, &value)
            .unwrap();
        batch.messages[0].created_at = super::super::service::now() + 2;
        batch
    }
    #[test]
    fn durable_trigger_is_unique_frozen_and_does_not_process_history() {
        let (_dir, paths, mut store, ids) = super::super::tests::fixture();
        let rule = Rule {
            enabled: true,
            accept: Some(Threshold::Ratio(9000)),
            ..Default::default()
        };
        save(&paths, &ids[0], None, &rule).unwrap();
        let mut data = batch(&store, &ids[0]);
        let fresh = data.messages[0].created_at;
        data.messages[0].created_at = super::super::service::now() - 10;
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, &ids[0], &data))
            .unwrap();
        assert!(decisions(&paths, "").unwrap().is_empty());
        data.messages[0].created_at = fresh;
        for _ in 0..2 {
            store
                .business_transaction(|db| {
                    super::super::repository::persist_detail(db, &ids[0], &data)
                })
                .unwrap();
        }
        let rows = decisions(&paths, "").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].decision, "accept");
        assert_eq!(rows[0].snapshot["accept_minor"], 18000);
        let snapshot = rows[0].snapshot.clone();
        save(
            &paths,
            &ids[0],
            None,
            &Rule {
                enabled: false,
                ..rule
            },
        )
        .unwrap();
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, &ids[0], &data))
            .unwrap();
        let rows = decisions(&paths, "").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "cancelled");
        assert_eq!(rows[0].snapshot, snapshot);
    }
    #[test]
    fn product_disabled_override_wins_and_removal_does_not_replay() {
        let (_dir, paths, mut store, ids) = super::super::tests::fixture();
        save(
            &paths,
            &ids[0],
            None,
            &Rule {
                enabled: true,
                accept: Some(Threshold::Ratio(9000)),
                ..Default::default()
            },
        )
        .unwrap();
        save(&paths, &ids[0], Some("99"), &Rule::default()).unwrap();
        let data = batch(&store, &ids[0]);
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, &ids[0], &data))
            .unwrap();
        assert!(decisions(&paths, "").unwrap().is_empty());
        remove_override(&paths, &ids[0], "99").unwrap();
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, &ids[0], &data))
            .unwrap();
        assert_eq!(decisions(&paths, "").unwrap().len(), 1);
    }
    #[test]
    fn disabled_rule_and_phone_ownership_fail_final_wire_admission() {
        let (_dir, paths, mut store, ids) = super::super::tests::fixture();
        let rule = Rule {
            enabled: true,
            accept: Some(Threshold::Ratio(9000)),
            ..Default::default()
        };
        save(&paths, &ids[0], None, &rule).unwrap();
        let data = batch(&store, &ids[0]);
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, &ids[0], &data))
            .unwrap();
        let id = decisions(&paths, "").unwrap()[0].id.clone();
        store
            .business_transaction(|db| {
                db.execute(
                    "UPDATE offer_decisions SET status='running' WHERE id=?1",
                    [&id],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(admit_wire(&paths, &ids[0], &id).is_ok());
        save(
            &paths,
            &ids[0],
            None,
            &Rule {
                enabled: false,
                ..rule
            },
        )
        .unwrap();
        assert!(admit_wire(&paths, &ids[0], &id).is_err());
        let phone = store.backups(&ids[0]).unwrap()[0].device_id;
        store
            .set_token_source(&ids[0], rv_core::workspace::TokenSource::Phone(Some(phone)))
            .unwrap();
        assert!(admit_wire(&paths, &ids[0], &id).is_err());
    }
    #[test]
    fn interrupted_unreserved_decision_is_cancelled_and_never_replayed() {
        let (_dir, paths, mut store, ids) = super::super::tests::fixture();
        save(
            &paths,
            &ids[0],
            None,
            &Rule {
                enabled: true,
                accept: Some(Threshold::Ratio(9000)),
                ..Default::default()
            },
        )
        .unwrap();
        let data = batch(&store, &ids[0]);
        store
            .business_transaction(|db| {
                super::super::repository::persist_detail(db, &ids[0], &data)?;
                db.execute(
                    "UPDATE offer_decisions SET status='running',updated_at=?1",
                    [super::super::service::now() - 241],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(pending_apps(&paths).unwrap().is_empty());
        assert_eq!(decisions(&paths, "").unwrap()[0].status, "cancelled");
    }
    #[test]
    fn restoring_inheritance_does_not_resurrect_a_running_old_global_decision() {
        let (_dir, paths, mut store, ids) = super::super::tests::fixture();
        save(
            &paths,
            &ids[0],
            None,
            &Rule {
                enabled: true,
                accept: Some(Threshold::Ratio(9000)),
                ..Default::default()
            },
        )
        .unwrap();
        let data = batch(&store, &ids[0]);
        store
            .business_transaction(|db| super::super::repository::persist_detail(db, &ids[0], &data))
            .unwrap();
        let row = decisions(&paths, "").unwrap().remove(0);
        store
            .business_transaction(|db| {
                db.execute(
                    "UPDATE offer_decisions SET status='running' WHERE id=?1",
                    [&row.id],
                )?;
                db.execute(
                    "UPDATE chat_messages SET created_at=?2 WHERE id=?1",
                    params![row.message_id, super::super::service::now() - 5],
                )?;
                Ok(())
            })
            .unwrap();
        save(&paths, &ids[0], Some("99"), &Rule::default()).unwrap();
        remove_override(&paths, &ids[0], "99").unwrap();
        assert!(admit_wire(&paths, &ids[0], &row.id).is_err());
    }
    #[test]
    fn one_global_rule_applies_to_both_accounts_and_product_override_is_scoped() {
        let (_dir, paths, mut store, ids) = super::super::tests::fixture();
        save_global(
            &paths,
            &Rule {
                enabled: true,
                accept: Some(Threshold::Ratio(9000)),
                ..Default::default()
            },
        )
        .unwrap();
        save(
            &paths,
            &ids[0],
            Some("99"),
            &Rule {
                enabled: true,
                accept: Some(Threshold::Amount(19000)),
                currency: Some("EUR".into()),
                ..Default::default()
            },
        )
        .unwrap();
        for id in &ids {
            let data = batch(&store, id);
            store
                .business_transaction(|db| super::super::repository::persist_detail(db, id, &data))
                .unwrap();
        }
        let rows = decisions(&paths, "").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.iter().find(|r| r.app_id == ids[0]).unwrap().decision,
            "skip"
        );
        assert_eq!(
            rows.iter().find(|r| r.app_id == ids[1]).unwrap().decision,
            "accept"
        );
        assert!(!follows_global(&paths, &ids[0], "99").unwrap());
        assert!(follows_global(&paths, &ids[1], "99").unwrap());
        save_global(&paths, &Rule::default()).unwrap();
        assert!(load(&paths, &ids[0], Some("99")).unwrap().enabled);
        assert!(!load(&paths, &ids[1], Some("99")).unwrap().enabled);
    }
    #[test]
    fn schema9_preserves_product_overrides_without_promoting_old_shop_defaults() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE app_instances(id TEXT PRIMARY KEY);
            INSERT INTO app_instances VALUES('shop');
            CREATE TABLE offer_rules(id TEXT PRIMARY KEY,app_id TEXT NOT NULL,product_id TEXT NOT NULL,enabled INTEGER NOT NULL,version INTEGER NOT NULL,use_default INTEGER NOT NULL DEFAULT 0,config TEXT NOT NULL,effective_at INTEGER NOT NULL,updated_at INTEGER NOT NULL,UNIQUE(app_id,product_id));
            CREATE TABLE offer_decisions(id TEXT PRIMARY KEY,status TEXT NOT NULL,rule_id TEXT NOT NULL);
            INSERT INTO offer_rules VALUES('old-default','shop','',1,3,0,'{}',1,1);
            INSERT INTO offer_rules VALUES('product','shop','99',1,2,0,'{}',1,1);
            INSERT INTO offer_rules VALUES('inherit','shop','100',0,1,1,'{}',1,1);
            INSERT INTO offer_decisions VALUES('d1','pending','old-default');
            INSERT INTO offer_decisions VALUES('d2','pending','product');").unwrap();
        migrate_global(&db).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM offer_rules WHERE app_id IS NULL",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM offer_rules", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            db.query_row(
                "SELECT status FROM offer_decisions WHERE id='d1'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "cancelled"
        );
        assert_eq!(
            db.query_row(
                "SELECT status FROM offer_decisions WHERE id='d2'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "pending"
        );
        db.execute(
            "INSERT INTO offer_rules VALUES('global',NULL,'',0,1,0,'{}',2,2)",
            [],
        )
        .unwrap();
        assert!(
            db.execute(
                "INSERT INTO offer_rules VALUES('another-global',NULL,'',0,1,0,'{}',2,2)",
                []
            )
            .is_err()
        );
        assert!(
            db.execute(
                "INSERT INTO offer_rules VALUES('another-shop-default','shop','',0,1,0,'{}',2,2)",
                []
            )
            .is_err()
        );
    }
    #[test]
    fn equal_accept_and_reject_boundaries_form_a_complete_split() {
        for threshold in [Threshold::Ratio(6000), Threshold::Amount(6000)] {
            let rule = Rule {
                enabled: true,
                accept: Some(threshold.clone()),
                reject: Some(threshold),
                currency: Some("EUR".into()),
            };
            validate(&rule).unwrap();
            assert_eq!(evaluate(&rule, 6000, Some(10000), "EUR").0, "accept");
            assert_eq!(evaluate(&rule, 5999, Some(10000), "EUR").0, "reject");
        }
    }
}
