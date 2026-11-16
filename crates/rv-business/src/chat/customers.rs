//! Counterparty data and language choices, independent of chat rendering and HTTP.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use rv_core::{StoreError, StorePaths, workspace::*};
fn profile_snapshot(payload:&Value)->Option<(Option<String>,Option<i64>)> {
    let data=payload.get("data").unwrap_or(payload);
    let location=data["location_description"].as_str().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned);
    let last=data["last_logged_in_at"].as_i64().or_else(||data["last_logged_in_at"].as_str()
        .and_then(|s|chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d|d.timestamp()));
    if location.is_none() && last.is_none() {None} else {Some((location,last))}
}
pub(super) fn migrate_profile_snapshots(db:&Connection)->Result<(),StoreError> {
    let mut query=db.prepare("PRAGMA table_info(chat_customers)")?;
    let columns=query.query_map([],|r|r.get::<_,String>(1))?.collect::<Result<Vec<_>,_>>()?;drop(query);
    for (name,kind) in [("location_description","TEXT"),("last_logged_in_at","INTEGER"),("profile_loaded_at","INTEGER")] {
        if !columns.iter().any(|c|c==name) {db.execute_batch(&format!("ALTER TABLE chat_customers ADD COLUMN {name} {kind}"))?;}
    }
    let mut query=db.prepare("SELECT id,data,updated_at FROM chat_customers WHERE profile_loaded_at IS NULL")?;
    let rows=query.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?)))?.collect::<Result<Vec<_>,_>>()?;drop(query);
    for (id,data,at) in rows {
        let payload:Value=serde_json::from_str(&data)?;
        if let Some((location,last))=profile_snapshot(&payload) {
            db.execute("UPDATE chat_customers SET location_description=?2,last_logged_in_at=?3,profile_loaded_at=?4 WHERE id=?1 AND profile_loaded_at IS NULL",params![id,location,last,at])?;
        }
    }
    Ok(())
}
pub(super) fn persist(
    db: &Connection,
    app: &AppId,
    conversation: &str,
    people: &[Participant],
) -> Result<(), StoreError> {
    db.execute(
        "DELETE FROM chat_conversation_customers WHERE conversation_id=?1",
        [conversation],
    )?;
    for p in people {
        let country = p.country_code.clone();
        let language = p.language.clone();
        let source = if language.is_some() {
            Some("profile")
        } else if country
            .as_deref()
            .and_then(translation::country_language)
            .is_some()
        {
            Some("country")
        } else {
            None
        };
        let language = language.or_else(|| {
            country
                .as_deref()
                .and_then(translation::country_language)
                .map(str::to_owned)
        });
        let avatar = p.avatar.as_ref().map(|image| image.url.clone());
        let timestamp = super::service::now();
        db.execute("INSERT INTO chat_customers(id,app_id,remote_user_id,username,display_name,avatar_url,country_code,preferred_language,language_source,data,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11) ON CONFLICT(app_id,remote_user_id) DO UPDATE SET username=excluded.username,display_name=excluded.display_name,avatar_url=COALESCE(excluded.avatar_url,chat_customers.avatar_url),country_code=COALESCE(excluded.country_code,chat_customers.country_code),preferred_language=CASE WHEN chat_customers.language_source='manual' THEN chat_customers.preferred_language ELSE COALESCE(excluded.preferred_language,chat_customers.preferred_language) END,language_source=CASE WHEN chat_customers.language_source='manual' THEN 'manual' ELSE COALESCE(excluded.language_source,chat_customers.language_source) END,data=excluded.data,updated_at=excluded.updated_at",params![uuid::Uuid::new_v4().to_string(),app.as_str(),p.remote_id,p.username.clone().unwrap_or_else(||p.name.clone()),p.name,avatar,country,language,source,p.payload.to_string(),timestamp])?;
        if let Some((location,last))=profile_snapshot(&p.payload) {
            db.execute("UPDATE chat_customers SET location_description=?3,last_logged_in_at=?4,profile_loaded_at=?5 WHERE app_id=?1 AND remote_user_id=?2 AND profile_loaded_at IS NULL",params![app.as_str(),p.remote_id,location,last,timestamp])?;
        }
        db.execute("INSERT OR IGNORE INTO chat_conversation_customers(conversation_id,customer_id) SELECT ?1,id FROM chat_customers WHERE app_id=?2 AND remote_user_id=?3",params![conversation,app.as_str(),p.remote_id])?;
    }
    Ok(())
}
pub(super) fn for_conversation(db: &Connection, id: &str) -> Result<Option<Customer>, StoreError> {
    db.query_row("SELECT c.id,c.display_name,c.country_code,c.preferred_language,c.language_source,c.tags,c.note,c.location_description,c.last_logged_in_at,c.profile_loaded_at FROM chat_customers c JOIN chat_conversation_customers link ON link.customer_id=c.id WHERE link.conversation_id=?1 ORDER BY c.id LIMIT 1",[id],|r|Ok(Customer{location:r.get(7)?,last_logged_in_at:r.get(8)?,profile_loaded_at:r.get(9)?,id:r.get(0)?,name:r.get(1)?,country_code:r.get(2)?,language:r.get(3)?,language_source:r.get(4)?,tags:serde_json::from_str(&r.get::<_,String>(5)?).unwrap_or_default(),note:r.get(6)?})).optional().map_err(Into::into)
}
pub fn set_customer_language(
    paths: &StorePaths,
    conversation: &str,
    language: &str,
) -> Result<(), String> {
    if !["zh", "en", "fr", "es", "de", "it", "pt", "nl"].contains(&language) {
        return Err("语言不受支持".into());
    }
    let mut store = WorkspaceStore::open(paths).map_err(|e| e.to_string())?;
    store.business_transaction(|db|{super::repository::schema(db)?;let customer=for_conversation(db,conversation)?.ok_or_else(||StoreError::Invalid("尚未读取客户资料".into()))?;db.execute("UPDATE chat_customers SET preferred_language=?2,language_source='manual',updated_at=?3 WHERE id=?1",params![customer.id,language,super::service::now()])?;Ok(())}).map_err(|e|e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{fixture,detail,REMOTE};
    #[test]
    fn profile_snapshot_is_saved_once_per_customer_and_account() {
        let (_dir,paths,mut store,ids)=fixture();
        let mut reply=detail();
        reply["opposite_users"][0]["data"]["location_description"]=serde_json::json!("Italie");
        reply["opposite_users"][0]["data"]["last_logged_in_at"]=serde_json::json!("2026-11-03T21:29:03Z");
        let batch=super::super::vinted::VintedChat.parse_detail(&store.load(&ids[0]).unwrap(),REMOTE,&reply).unwrap();
        store.business_transaction(|db|super::super::repository::persist_detail(db,&ids[0],&batch)).unwrap();
        let c=conversations(&paths).unwrap().remove(0);
        let first=thread(&paths,&c.id).unwrap().customer.unwrap();
        assert_eq!(first.location.as_deref(),Some("Italie"));assert!(first.last_logged_in_at.is_some());assert!(first.profile_loaded_at.is_some());
        reply["opposite_users"][0]["data"]["location_description"]=serde_json::json!("Pays-Bas, Enschede");
        reply["opposite_users"][0]["data"]["last_logged_in_at"]=serde_json::json!("2026-11-04T21:29:03Z");
        let batch=super::super::vinted::VintedChat.parse_detail(&store.load(&ids[0]).unwrap(),REMOTE,&reply).unwrap();
        store.business_transaction(|db|super::super::repository::persist_detail(db,&ids[0],&batch)).unwrap();
        let saved=thread(&paths,&c.id).unwrap().customer.unwrap();
        assert_eq!(saved.id,first.id);assert_eq!(saved.location,first.location);assert_eq!(saved.last_logged_in_at,first.last_logged_in_at);assert_eq!(saved.profile_loaded_at,first.profile_loaded_at);
        let batch=super::super::vinted::VintedChat.parse_detail(&store.load(&ids[1]).unwrap(),REMOTE,&reply).unwrap();
        store.business_transaction(|db|super::super::repository::persist_detail(db,&ids[1],&batch)).unwrap();
        let rows=conversations(&paths).unwrap();let other=rows.iter().find(|c|c.app_id==ids[1]).unwrap();
        let other=thread(&paths,&other.id).unwrap().customer.unwrap();
        assert_ne!(other.id,saved.id);assert_eq!(other.location.as_deref(),Some("Pays-Bas, Enschede"));
    }
    #[test]
    fn old_cached_profile_is_migrated_without_a_network_lookup() {
        let (_dir,paths,mut store,ids)=fixture();let mut reply=detail();
        reply["opposite_users"][0]["data"]["location_description"]=serde_json::json!("Italie");
        reply["opposite_users"][0]["data"]["last_logged_in_at"]=serde_json::json!("2026-11-03T21:29:03Z");
        let batch=super::super::vinted::VintedChat.parse_detail(&store.load(&ids[0]).unwrap(),REMOTE,&reply).unwrap();
        store.business_transaction(|db| {
            super::super::repository::persist_detail(db,&ids[0],&batch)?;
            db.execute_batch("ALTER TABLE chat_customers DROP COLUMN location_description; ALTER TABLE chat_customers DROP COLUMN last_logged_in_at; ALTER TABLE chat_customers DROP COLUMN profile_loaded_at; UPDATE chat_schema SET version=5;")?;
            super::super::repository::schema(db)?;super::super::repository::schema(db)?;Ok(())
        }).unwrap();
        let c=conversations(&paths).unwrap().remove(0);let customer=thread(&paths,&c.id).unwrap().customer.unwrap();
        assert_eq!(customer.location.as_deref(),Some("Italie"));assert!(customer.last_logged_in_at.is_some());assert!(customer.profile_loaded_at.is_some());
    }
    #[test]
    fn absent_profile_fields_do_not_mark_an_empty_snapshot_as_loaded() {
        assert!(profile_snapshot(&serde_json::json!({"data":{"id":42,"login_name":"name"}})).is_none());
        assert!(profile_snapshot(&serde_json::json!({"data":{"location_description":"","last_logged_in_at":null}})).is_none());
        assert_eq!(profile_snapshot(&serde_json::json!({"data":{"location_description":" Italie ","last_logged_in_at":"invalid"}})),Some((Some("Italie".into()),None)));
    }
}
