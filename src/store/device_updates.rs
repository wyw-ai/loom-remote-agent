//! Persist an intent before contacting the device. A lost receipt is reconciled
//! against the live digest, never by issuing a second write.
use super::*;
use sha2::{Digest, Sha256};

fn key(owner: &str, scope: &Value) -> String {
    let bytes = json!([
        owner,
        scope["instance"],
        scope["host"],
        scope["publisher"],
        scope["app"]
    ])
    .to_string();
    format!("{:x}", Sha256::digest(bytes))
}

fn ledger(c: &Connection, owner: &str, scope: &Value) -> Result<Value> {
    match load(c, owner, "device_update", &key(owner, scope)) {
        Ok(v) => Ok(v),
        Err(StoreError::NotFound) => Ok(json!({})),
        Err(e) => Err(e),
    }
}

impl Store {
    pub(crate) fn previous_device_release(
        &self,
        owner: &str,
        scope: &Value,
        current: &Value,
    ) -> Result<Option<Value>> {
        self.read(|c| {
            let row = ledger(c, owner, scope)?;
            for pair in [&row["intent"], &row["last"]] {
                if pair["to"] == *current && pair["from"].is_object() {
                    return Ok(Some(pair["from"].clone()));
                }
            }
            Ok(None)
        })
    }

    /// Consume a preview once, including across concurrent RA replicas.
    pub(crate) fn begin_device_update(&self, w: &Work, cid: &str, plan: &Value) -> Result<bool> {
        self.tx(|c| {
            let run = work::run_for_lease(c, w)?;
            let owner = field(&run, "owner")?;
            let mut call = load(c, owner, "tool_call", cid)?;
            let mut preview = load(c, owner, "tool_call", field(plan, "plan_id")?)?;
            if call["run_id"] != run["id"]
                || call["tool_id"] != "device_apps"
                || call["arguments"]["action"] != plan["operation"]
                || call["arguments"]["plan_id"] != plan["plan_id"]
                || preview["update_preview"] != *plan
                || preview["status"] != "completed"
                || plan["session_id"] != run["session_id"]
                || plan["agent_id"] != run["agent_id"]
            {
                return Err(StoreError::Conflict("device update scope changed".into()));
            }
            if preview["consumed_by"] == cid {
                return Ok(false);
            }
            let ts = now(c)?;
            if !preview["consumed_by"].is_null()
                || ts - preview["created_at"].as_i64().unwrap_or_default() > 900
            {
                return Err(StoreError::Conflict(
                    "preview expired or used; check the installed version first".into(),
                ));
            }
            let mut row = ledger(c, owner, plan)?;
            if row["intent"]["started"]
                .as_i64()
                .is_some_and(|v| ts - v < 180)
            {
                return Err(StoreError::Conflict(
                    "an update is pending verification; check again later".into(),
                ));
            }
            if row["intent"]["to"] == plan["from"] {
                row["last"] = row["intent"].take();
            }
            row["intent"] = json!({"cid":cid,"started":ts,"from":plan["from"],"to":plan["to"]});
            if row["id"].is_string() {
                save(c, "device_update", &row)?;
            } else {
                create(c, owner, "device_update", &key(owner, plan), None, row)?;
            }
            preview["consumed_by"] = json!(cid);
            save(c, "tool_call", &preview)?;
            call["update_dispatched"] = json!(true);
            save(c, "tool_call", &call)?;
            Ok(true)
        })
    }

    pub(crate) fn finish_device_update(&self, owner: &str, cid: &str, plan: &Value) -> Result<()> {
        self.tx(|c| {
            let mut row = ledger(c, owner, plan)?;
            if row["intent"]["cid"] == cid {
                row["last"] = row["intent"].take();
                save(c, "device_update", &row)?;
            }
            Ok(())
        })
    }
}

#[test]
fn device_update_preview_is_consumed_once_and_rollback_is_scoped_to_live_release() -> Result<()> {
    let db = Store::open(":memory:")?;
    let (sid, _, w) = tests::setup(&db);
    let preview = db.record_call(
        &w,
        "tool_call",
        json!({"tool_id":"device_apps","entry":"direct","arguments":{"action":"preview_update"}}),
    )?;
    let pid = field(&preview, "id")?;
    let plan = json!({"host":"pc","instance":"oi","publisher":"lab","app":"bundle:tools","operation":"upgrade",
        "agent_id":w.run["agent_id"],"session_id":sid,"plan_id":pid,
        "from":{"version":"1.0.0","sha256":"a".repeat(64)},"to":{"version":"1.1.0","sha256":"b".repeat(64)}});
    db.update_call(
        &w,
        "tool_call",
        pid,
        json!({"status":"completed","update_preview":plan}),
    )?;
    let request = json!({"tool_id":"device_apps","entry":"direct","arguments":{"action":"upgrade","plan_id":pid}});
    let call = db.record_call(&w, "tool_call", request.clone())?;
    let cid = field(&call, "id")?;
    let mut bad = plan.clone();
    bad["to"]["version"] = json!("2.0.0");
    assert!(db.begin_device_update(&w, cid, &bad).is_err());
    let created = preview["created_at"].clone();
    let set_preview_time = |value: Value| {
        db.tx(|c| {
            let mut row = load(c, "u", "tool_call", pid)?;
            row["created_at"] = value;
            save(c, "tool_call", &row)
        })
    };
    set_preview_time(json!(0))?;
    assert!(db.begin_device_update(&w, cid, &plan).is_err());
    set_preview_time(created)?;
    assert!(db.begin_device_update(&w, cid, &plan)?);
    assert!(!db.begin_device_update(&w, cid, &plan)?);
    let second = db.record_call(&w, "tool_call", request)?;
    assert!(
        db.begin_device_update(&w, field(&second, "id")?, &plan)
            .is_err()
    );
    assert!(
        db.previous_device_release("u", &plan, &plan["from"])?
            .is_none()
    );
    assert_eq!(
        db.previous_device_release("u", &plan, &plan["to"])?,
        Some(plan["from"].clone())
    );
    db.finish_device_update("u", cid, &plan)?;
    assert_eq!(
        db.previous_device_release("u", &plan, &plan["to"])?,
        Some(plan["from"].clone())
    );
    assert!(
        db.previous_device_release("other", &plan, &plan["to"])?
            .is_none()
    );
    for field in ["host", "app", "publisher", "instance"] {
        let mut other = plan.clone();
        other[field] = json!("different");
        assert!(
            db.previous_device_release("u", &other, &plan["to"])?
                .is_none()
        );
    }
    Ok(())
}
