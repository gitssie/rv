//! Explicit address confirmation -> one label order -> bounded read-only result checks.
use super::{context::Session, *};
use serde::{Deserialize, Serialize};
use serde_json::json;
const API: &str = "https://www.vinted.com/api/v2";
const GATEWAY: &str = "https://api.vinted.com/shipping-estimation/external";

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AddressForm {
    pub full_name: String,
    pub country_code: String,
    pub region: String,
    pub city: String,
    pub line_1: String,
    pub line_2: String,
    pub postal_code: String,
    pub telephone: String,
}
impl AddressForm {
    pub fn generated(v: address_generator::FranceAddress) -> Self {
        Self {
            full_name: v.full_name,
            country_code: v.country_code.into(),
            region: v.region.unwrap_or_default(),
            city: v.city,
            line_1: v.line1,
            line_2: String::new(),
            postal_code: v.postal_code,
            telephone: v.telephone.unwrap_or_default(),
        }
    }
    pub fn validate(&self, phone: bool) -> Result<(), String> {
        if self.country_code.trim() != "FR" {
            return Err("当前仅支持法国发货地址".into());
        }
        if [&self.full_name, &self.city, &self.line_1]
            .iter()
            .any(|v| v.trim().is_empty() || v.len() > 500)
        {
            return Err("请填写姓名、地址和城市".into());
        }
        if self.postal_code.trim().len() != 5
            || !self.postal_code.trim().bytes().all(|b| b.is_ascii_digit())
        {
            return Err("请输入5位法国邮编".into());
        }
        if phone && self.telephone.trim().is_empty() {
            return Err("承运商要求填写联系电话".into());
        }
        Ok(())
    }
    fn body(&self, shipping_order: &str) -> Value {
        json!({"shipping_order_id":numeric(shipping_order),"address_form":{"full_name":self.full_name.trim(),"country_code":"FR","region":nullable(&self.region),"city":self.city.trim(),"line_1":self.line_1.trim(),"line_2":nullable(&self.line_2),"postal_code":self.postal_code.trim()}})
    }
}
fn nullable(s: &str) -> Value {
    if s.trim().is_empty() {
        Value::Null
    } else {
        json!(s.trim())
    }
}
fn numeric(s: &str) -> Value {
    s.parse::<u64>().map_or_else(|_| json!(s), |v| json!(v))
}
fn identity(v: &Value) -> Option<String> {
    let id = v
        .as_str()
        .map(str::to_owned)
        .or_else(|| v.as_u64().map(|v| v.to_string()))?;
    (!id.is_empty()
        && id.len() <= 24
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.bytes().any(|b| b != b'0'))
    .then_some(id)
}
#[derive(Clone)]
pub struct ShippingDraft {
    pub carrier: String,
    pub address: AddressForm,
    pub needs_address: bool,
    pub needs_phone: bool,
    order: String,
    shipment: String,
    shipping_order: String,
    address_id: Option<String>,
    option_body: Value,
}
pub enum Preparation {
    Pdf(Vec<u8>),
    Form(ShippingDraft),
    Pending,
}

async fn transaction(s: &mut Session) -> Result<Value, String> {
    let reply = s
        .exchange(
            reqwest::Method::GET,
            format!("{API}/transactions/{}", s.order),
            None,
        )
        .await?;
    let t = &reply["transaction"];
    if identity(&t["id"]).as_deref() != Some(s.order.as_str()) {
        return Err("物流订单与会话不一致".into());
    }
    Ok(t.clone())
}
fn shipment(t: &Value) -> Result<String, String> {
    identity(&t["shipment"]["id"]).ok_or("订单未返回物流 ID".into())
}
fn status(t: &Value) -> Result<i64, String> {
    t["shipment"]["status"]
        .as_i64()
        .ok_or("订单未返回物流状态".into())
}
fn ready(status: i64) -> bool {
    matches!(status, 220 | 230 | 250)
}
async fn shipping_profile(s: &mut Session, shipping_order: &str) -> Result<Value, String> {
    let reply = s
        .exchange(
            reqwest::Method::GET,
            format!("{GATEWAY}/shipping_orders/{shipping_order}/shipping_profile"),
            None,
        )
        .await?;
    parse_shipping_profile(&reply)
}
fn parse_shipping_profile(reply: &Value) -> Result<Value, String> {
    let profile = reply
        .get("shipping_profile")
        .filter(|v| v.is_object())
        .ok_or("本笔面单发货资料响应无效")?;
    if !profile
        .get("address")
        .is_some_and(|a| a.is_null() || a.is_object())
    {
        return Err("本笔面单地址响应无效".into());
    }
    Ok(profile.clone())
}

fn existing_address(a: &Value) -> AddressForm {
    let text = |key: &str| a[key].as_str().unwrap_or("").to_owned();
    AddressForm {
        full_name: text("full_name"),
        country_code: a["country_code"].as_str().unwrap_or("FR").into(),
        region: text("region"),
        city: text("city"),
        line_1: text("line_1"),
        line_2: text("line_2"),
        postal_code: text("postal_code"),
        telephone: String::new(),
    }
}
fn options(reply: &Value) -> Result<(String, bool, Value), String> {
    let o = reply
        .get("label_options")
        .filter(|v| v.is_object())
        .ok_or("面单选项响应无效")?;
    let drops = o["drop_offs"].as_array().ok_or("承运商未提供寄件方式")?;
    let drop = drops
        .iter()
        .find(|d| d["type"] == "point")
        .or_else(|| (drops.len() == 1).then(|| &drops[0]))
        .ok_or("此订单需要选择寄件方式，请先在 Vinted 确认")?;
    if drop["type"] == "home" {
        return Err("此订单需要预约上门取件，请先在 Vinted 确认".into());
    }
    let items = drop["options"].as_array().ok_or("承运商未提供面单类型")?;
    let printable = items
        .iter()
        .find(|o| {
            o["requires_pickup_date"] != true
                && o["requires_pickup_time"] != true
                && o["label_types"]
                    .as_array()
                    .is_some_and(|types| types.iter().any(|v| v == "printable"))
        })
        .ok_or("承运商未提供可直接下载的 PDF 面单".to_owned())?;
    let mut body = json!({"label_type":"printable","drop_off_type":if drops.len()>1 {drop["type"].clone()} else {Value::Null}});
    if printable["free_reusable_packaging_available"] == true {
        body["reusable_package_selected"] = json!(false);
    }
    Ok((
        o["carrier"]["name"].as_str().unwrap_or("").into(),
        o["sender"]["phone_number_requirement"] == "mandatory",
        body,
    ))
}
async fn draft(s: &mut Session, t: &Value) -> Result<ShippingDraft, String> {
    let shipment = shipment(t)?;
    let o = s
        .exchange(
            reqwest::Method::GET,
            format!("{API}/shipments/{shipment}/label_options?drop_off_rewrite=true"),
            None,
        )
        .await?;
    let (carrier, phone_required, option_body) = options(&o)?;
    let shipping_order =
        shipping_order_id(&o).ok_or("面单选项未提供发货订单 ID，未读取或修改默认地址")?;
    let profile = shipping_profile(s, &shipping_order).await?;
    let a = &profile["address"];
    let address_id = identity(&a["id"]);
    let needs_address = address_id.is_none() || a["is_complete"] != true;
    let mut address = existing_address(a);
    address.telephone = profile["phone_number"].as_str().unwrap_or("").into();
    let needs_phone = phone_required && address.telephone.trim().is_empty();
    Ok(ShippingDraft {
        carrier,
        address,
        needs_address,
        needs_phone,
        order: s.order.clone(),
        shipment,
        shipping_order,
        address_id,
        option_body,
    })
}
fn phone_body(phone: &str, shipping_order: &str) -> Value {
    json!({"shipping_order_id":shipping_order,"shipping_phone_number":phone.trim(),"save_for_later":false})
}

fn shipping_order_id(options: &Value) -> Option<String> {
    identity(&options["label_options"]["shipping_order_id"])
}

async fn attempt_status(s: &mut Session) -> Result<Option<String>, String> {
    s.store
        .business_transaction(|db| {
            super::super::repository::schema(db)?;
            use rusqlite::OptionalExtension;
            db.query_row(
                "SELECT status FROM chat_shipping_orders WHERE conversation_id=?1 AND order_id=?2",
                rusqlite::params![s.conversation.id, s.order],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
        })
        .map_err(|e| e.to_string())
}
fn finish(s: &mut Session, state: &str) -> Result<(), String> {
    s.store.business_transaction(|db| {super::super::repository::schema(db)?;db.execute("UPDATE chat_shipping_orders SET status=?3,updated_at=?4 WHERE conversation_id=?1 AND order_id=?2",rusqlite::params![s.conversation.id,s.order,state,chrono::Utc::now().timestamp()])?;Ok(())}).map_err(|e|e.to_string())
}
async fn prepare_inner(mut s: Session) -> Result<Preparation, String> {
    let t = transaction(&mut s).await?;
    let state = status(&t)?;
    if ready(state) {
        let r = s.label(&shipment(&t)?).await?;
        let pdf = s.pdf(&r).await?;
        finish(&mut s, "completed")?;
        return Ok(Preparation::Pdf(pdf));
    }
    if state == 210 {
        finish(&mut s, "failed")?;
    }
    if state == 200 || attempt_status(&mut s).await?.is_some_and(|v| v != "failed") {
        return wait_for_label(&mut s).await;
    }
    if !(0..200).contains(&state) && state != 210 {
        return Err("当前订单状态不能申请面单".into());
    }
    Ok(Preparation::Form(draft(&mut s, &t).await?))
}
pub async fn prepare(
    paths: StorePaths,
    id: AppId,
    key: String,
    message: String,
) -> Result<Preparation, String> {
    crate::executor::runtime()?
        .spawn(async move { prepare_inner(Session::open(paths, id, key, message).await?).await })
        .await
        .map_err(|_| "面单操作中断".to_owned())?
}
pub async fn submit(
    paths: StorePaths,
    id: AppId,
    key: String,
    message: String,
    expected: ShippingDraft,
    form: AddressForm,
) -> Result<Preparation, String> {
    crate::executor::runtime()?
        .spawn(async move {
            let mut s = Session::open(paths, id, key, message).await?;
            if s.order != expected.order {
                return Err("订单已变化，请重新获取面单".into());
            }
            let t = transaction(&mut s).await?;
            let state = status(&t)?;
            if state == 210 {
                finish(&mut s, "failed")?;
            }
            if ready(state)
                || state == 200
                || attempt_status(&mut s).await?.is_some_and(|v| v != "failed")
            {
                return prepare_inner(s).await;
            }
            if !(0..200).contains(&state) && state != 210 {
                return Err("当前订单状态不能申请面单".into());
            }
            let current = draft(&mut s, &t).await?;
            if current.shipment != expected.shipment
                || current.option_body != expected.option_body
                || current.shipping_order != expected.shipping_order
                || current.address_id != expected.address_id
                || current.needs_address != expected.needs_address
                || current.needs_phone != expected.needs_phone
            {
                return Err("发货资料已变化，请重新获取面单".into());
            }
            if current.needs_address {
                form.validate(current.needs_phone)?;
                s.exchange(
                    reqwest::Method::POST,
                    format!("{GATEWAY}/shipping_address"),
                    Some(form.body(&current.shipping_order)),
                )
                .await?;
            }
            if current.needs_phone {
                if form.telephone.trim().is_empty() {
                    return Err("请填写联系电话".into());
                }
                let body = phone_body(&form.telephone, &current.shipping_order);
                s.exchange(
                    reqwest::Method::PUT,
                    format!("{GATEWAY}/shipping_phone_number"),
                    Some(body),
                )
                .await?;
            }
            // Read back server completion; an HTTP acknowledgement alone is insufficient.
            let confirmed = draft(&mut s, &t).await?;
            if confirmed.needs_address || confirmed.needs_phone {
                return Err("发货资料尚未确认完整，请重新获取面单".into());
            }
            if (current.needs_address && !same_address(&form, &confirmed.address))
                || (current.needs_phone
                    && phone_digits(&form.telephone) != phone_digits(&confirmed.address.telephone))
            {
                return Err("服务器保存的发货资料与确认内容不一致，请重新获取面单".into());
            }
            let mut body = confirmed.option_body.clone();
            body["seller_address_id"] =
                numeric(confirmed.address_id.as_deref().ok_or("缺少发货地址 ID")?);
            s.check()?;
            let claimed = s
                .store
                .business_transaction(|db| {
                    super::super::repository::schema(db)?;
                    reserve(db, &s.conversation.id, &s.order).map_err(Into::into)
                })
                .map_err(|e| e.to_string())?;
            if !claimed {
                return Ok(Preparation::Pending);
            }
            match s.order(body).await {
                Ok(()) => finish(&mut s, "submitted")?,
                Err(super::context::OrderFailure::Rejected(error)) => {
                    finish(&mut s, "failed")?;
                    return Err(error);
                }
                Err(super::context::OrderFailure::Unknown) => finish(&mut s, "unknown")?,
            }
            wait_for_label(&mut s).await
        })
        .await
        .map_err(|_| "面单操作中断".to_owned())?
}

async fn wait_for_label(s: &mut Session) -> Result<Preparation, String> {
    // Generation is asynchronous. These checks never repeat the order request.
    for delay in [1, 2, 4, 8, 15] {
        tokio::time::sleep(Duration::from_secs(delay)).await;
        let Ok(t) = transaction(s).await else {
            continue;
        };
        if status(&t) == Ok(210) {
            finish(s, "failed")?;
            return Err("平台生成面单失败，可以重新获取".into());
        }
        if status(&t).is_ok_and(ready) {
            let r = s.label(&shipment(&t)?).await?;
            let bytes = s.pdf(&r).await?;
            finish(s, "completed")?;
            return Ok(Preparation::Pdf(bytes));
        }
    }
    Ok(Preparation::Pending)
}

fn reserve(db: &rusqlite::Connection, conversation: &str, order: &str) -> rusqlite::Result<bool> {
    Ok(db.execute("INSERT INTO chat_shipping_orders(conversation_id,order_id,status,updated_at) VALUES(?1,?2,'running',?3) ON CONFLICT(conversation_id,order_id) DO UPDATE SET status='running',updated_at=excluded.updated_at WHERE chat_shipping_orders.status='failed'",rusqlite::params![conversation,order,chrono::Utc::now().timestamp()])?==1)
}

fn same_address(a: &AddressForm, b: &AddressForm) -> bool {
    [
        &a.full_name,
        &a.country_code,
        &a.region,
        &a.city,
        &a.line_1,
        &a.line_2,
        &a.postal_code,
    ]
    .into_iter()
    .zip([
        &b.full_name,
        &b.country_code,
        &b.region,
        &b.city,
        &b.line_1,
        &b.line_2,
        &b.postal_code,
    ])
    .all(|(a, b)| a.trim() == b.trim())
}
fn phone_digits(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn label_address_comes_from_the_shipping_order_profile_not_default_or_billing_address() {
        let response = json!({"shipping_profile":{"address":null,"phone_number":null},"address":{"id":88,"is_complete":true},"billing_address":{"id":99,"is_complete":true}});
        let profile = parse_shipping_profile(&response).unwrap();
        assert!(profile["address"].is_null());
        assert!(parse_shipping_profile(&json!({"address":{"id":88,"is_complete":true}})).is_err());
        let form = AddressForm::default();
        assert_eq!(
            form.body("27061291003")["shipping_order_id"],
            json!(27061291003u64)
        );
    }
    #[test]
    fn fresh_remote_snapshot_keeps_the_local_conversation_for_foreign_key_reservation() {
        let cached:Conversation=serde_json::from_value(json!({"id":"local-c","app_id":"0644840F-0E96-4262-B39C-98928312D77D","remote_id":"remote-c","title":"Buyer","account":"Store","bundle":"lt.manodrabuziai.fr","avatar":null,"preview":"","updated_at":1,"unread":false,"allow_reply":true,"kind":"order","items":[],"payload":{}})).unwrap();
        let mut fresh = cached.clone();
        fresh.id = "fresh-parser-id".into();
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE chat_conversations(id TEXT PRIMARY KEY);INSERT INTO chat_conversations VALUES('local-c');CREATE TABLE chat_shipping_orders(conversation_id TEXT REFERENCES chat_conversations(id),order_id TEXT,status TEXT,updated_at INTEGER,PRIMARY KEY(conversation_id,order_id));").unwrap();
        assert!(reserve(&db, &fresh.id, "123").is_err());
        let bound = super::super::context::bind_fresh(fresh, &cached).unwrap();
        assert!(reserve(&db, &bound.id, "123").unwrap());
    }
    #[test]
    fn phone_shipping_order_id_is_a_string_even_when_options_return_a_number() {
        let id = identity(&json!(27061291003u64)).unwrap();
        let body = phone_body(" +33670835002 ", &id);
        assert_eq!(body["shipping_order_id"], json!("27061291003"));
        assert_eq!(body["shipping_phone_number"], "+33670835002");
        assert_eq!(body["save_for_later"], false);
        assert!(body.get("phone_number").is_none());
    }
    #[test]
    fn phone_uses_shipping_order_id_from_live_label_options() {
        let options = json!({"label_options":{"shipping_order_id":27061291003u64}});
        assert_eq!(shipping_order_id(&options).as_deref(), Some("27061291003"));
        assert!(
            shipping_order_id(&json!({"transaction":{"shipping_order_id":27061291003u64},"order_id":24116758684u64}))
            .is_none()
        );
    }
    #[test]
    fn generated_form_does_not_substitute_order_id_or_include_phone_in_address() {
        let form = AddressForm {
            full_name: " Test ".into(),
            country_code: "FR".into(),
            city: "Paris".into(),
            line_1: "11 Rue Test".into(),
            postal_code: "75001".into(),
            telephone: "+33600000000".into(),
            ..Default::default()
        };
        assert!(form.validate(true).is_ok());
        let body = form.body("123");
        assert_eq!(body["shipping_order_id"], 123);
        assert!(body.get("phone_number").is_none());
        assert_eq!(body["address_form"]["full_name"], "Test");
        assert_eq!(form.body("123")["shipping_order_id"], 123);
    }
    #[test]
    fn only_server_offered_pdf_without_scheduling_is_selected() {
        let mut v = json!({"label_options":{"carrier":{"name":"Carrier"},"sender":{"phone_number_requirement":"mandatory"},"drop_offs":[{"type":"point","options":[{"label_types":["printable","digital"]}]}]}});
        let (_, phone, b) = options(&v).unwrap();
        assert!(phone);
        assert_eq!(b["label_type"], "printable");
        v["label_options"]["drop_offs"][0]["options"][0]["requires_pickup_date"] = json!(true);
        assert!(options(&v).is_err());
        v["label_options"]["drop_offs"][0]["type"] = json!("home");
        assert!(options(&v).is_err());
    }
    #[test]
    fn only_explicit_completed_statuses_are_pdf_ready() {
        for s in [1, 100, 150, 200, 210, 300] {
            assert!(!ready(s));
        }
        for s in [220, 230, 250] {
            assert!(ready(s));
        }
    }
    #[test]
    fn duplicate_or_unknown_label_orders_cannot_be_replayed() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE chat_shipping_orders(conversation_id TEXT,order_id TEXT,status TEXT,updated_at INTEGER,PRIMARY KEY(conversation_id,order_id));").unwrap();
        assert!(reserve(&db, "c", "123").unwrap());
        assert!(!reserve(&db, "c", "123").unwrap());
        for status in ["unknown", "submitted", "completed"] {
            db.execute("UPDATE chat_shipping_orders SET status=?1", [status])
                .unwrap();
            assert!(!reserve(&db, "c", "123").unwrap());
        }
        db.execute("UPDATE chat_shipping_orders SET status='failed'", [])
            .unwrap();
        assert!(reserve(&db, "c", "123").unwrap());
    }
    #[test]
    fn readback_must_match_the_confirmed_sender() {
        let a = AddressForm {
            full_name: "Person A".into(),
            country_code: "FR".into(),
            city: "Paris".into(),
            line_1: "Street A".into(),
            postal_code: "75001".into(),
            ..Default::default()
        };
        assert!(same_address(&a, &a));
        let mut b = a.clone();
        b.line_1 = "Street B".into();
        assert!(!same_address(&a, &b));
        assert_eq!(phone_digits("+33 6 00 00"), phone_digits("+3360000"));
    }
}
