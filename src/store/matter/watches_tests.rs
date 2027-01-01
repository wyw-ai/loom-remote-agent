use super::*;
use crate::store::tests::setup;

const RULE: &str = "return function(e) if e.payload.x>2 then return 'wake' elseif e.payload.x==2 then return 'collect' else return 'ignore' end end";
fn spec() -> Value {
    json!({"type":"object","properties":{"x":{"type":"number"}},"required":["x"]})
}
fn event(id: &str, x: i64) -> Value {
    json!({"instance_ref":"device","event":"changed","event_id":id,"payload":{"x":x}})
}

fn watch_fixture(db: &Store) -> (Work, Value) {
    let (sid, _, active) = setup(db);
    let m = db
        .bind_matter(
            "u",
            "reader",
            &json!({"matter_id":"report","session_id":sid,"title":"Test","goal":"Test event"}),
        )
        .unwrap();
    let config = json!({
        "matter_id":"report", "matter_revision":m["revision"], "purpose":"test",
        "schema":spec(), "code":RULE, "event":"changed", "app":"meter", "once":true,
        "connection":"lab", "instance_ref":"device", "event_revision":"r1", "binding":"b"
    });
    (active, config)
}

fn claim(db: &Store, wid: &str, lease: &str) -> Value {
    db.tx(|c| {
        let mut w = get(c, "u", "reader", "report", wid)?;
        w["status"] = "listening".into();
        put(c, &w, Some(lease), Some(30))?;
        Ok(w)
    })
    .unwrap()
}

#[test]
fn bounded_rule_checks_payload_and_does_not_run_actions() {
    let schema = spec();
    let mut f = event("a", 3);
    assert_eq!(event_decision(RULE, &schema, &f).unwrap(), "wake");
    for code in [
        "return function(e) return os.execute('never') end",
        "return function(e) return {} end",
        "return function(e) while true do end end",
    ] {
        assert!(event_decision(code, &schema, &f).is_err());
    }
    f["payload"]["x"] = "3".into();
    assert!(event_decision(RULE, &schema, &f).is_err());
    f["payload"] = json!({});
    assert!(event_decision(RULE, &schema, &f).is_err());
}

#[test]
fn rule_updates_retain_position_but_new_event_contracts_require_a_fresh_watch() {
    let db = Store::open(":memory:").unwrap();
    let (active, config) = watch_fixture(&db);
    let row = db.install_watch(&active.run, "p1", &config).unwrap();
    let wid = field(&row, "watch_id").unwrap();
    let mut w = claim(&db, wid, "reader-1");
    assert!(
        db.watch_frame(&mut w, "reader-1", "c1", &event("1", 0))
            .unwrap()
    );
    let read = |id: &str| db.read(|c| get(c, "u", "reader", "report", id)).unwrap();

    let mut edit = config.clone();
    edit["watch_id"] = wid.into();
    edit["expected_revision"] = row["revision"].clone();
    edit["code"] = "return function(e) return 'ignore' end".into();
    let updated = db.install_watch(&active.run, "p2", &edit).unwrap();
    assert_eq!(read(wid)["cursor"], "c1");
    assert!(
        !db.watch_frame(&mut w, "reader-1", "c2", &event("2", 4))
            .unwrap()
    );

    edit["expected_revision"] = updated["revision"].clone();
    edit["event_revision"] = "r2".into();
    assert!(matches!(
        db.install_watch(&active.run, "p3", &edit),
        Err(StoreError::Conflict(msg)) if msg == CONTRACT_CHANGED
    ));
    assert_eq!(read(wid)["event_revision"], "r1");
    assert_eq!(read(wid)["cursor"], "c1");
    db.control_watch("u", "reader", "report", wid, "stop", 2)
        .unwrap();
    let mut next = config;
    next["event_revision"] = "r2".into();
    let fresh = db.install_watch(&active.run, "p4", &next).unwrap();
    let new_id = field(&fresh, "watch_id").unwrap();
    assert_ne!(new_id, wid);
    assert!(read(new_id)["cursor"].is_null());
    assert_eq!(read(wid)["cursor"], "c1");
}

#[test]
fn transient_status_releases_lease_and_resumes_the_committed_cursor_only() {
    let db = Store::open(":memory:").unwrap();
    let (active, config) = watch_fixture(&db);
    let row = db.install_watch(&active.run, "p1", &config).unwrap();
    let wid = field(&row, "watch_id").unwrap();
    let mut w = claim(&db, wid, "first");
    assert!(
        db.watch_frame(&mut w, "first", "c1", &event("1", 0))
            .unwrap()
    );
    for (status, header, retry) in [
        (408, None, Some(RECONNECT_SECS)),
        (429, Some("46"), Some(46)),
        (503, Some("bad"), Some(RECONNECT_SECS)),
        (403, None, None),
        (409, None, None),
        (410, None, None),
    ] {
        let mut w = claim(&db, wid, "retry");
        w["cursor"] = "uncommitted".into();
        let mut delay = RECONNECT_SECS;
        let result = stream_status(status, header, &mut delay);
        assert!(result.is_err());
        let now_before = db.read(|c| now(c)).unwrap();
        release(&db, &w, "retry", result, delay).unwrap();
        let saved = db.read(|c| get(c, "u", "reader", "report", wid)).unwrap();
        assert_eq!(saved["cursor"], "c1");
        let (lease, due): (Option<String>, Option<i64>) = db
            .read(|c| {
                Ok(c.query_row(
                    "SELECT lease,due FROM matter_watches WHERE id=?",
                    [wid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?)
            })
            .unwrap();
        assert!(lease.is_none());
        if let Some(secs) = retry {
            assert_eq!(saved["status"], "connecting");
            assert_eq!(delay, secs);
            assert!(due.unwrap() >= now_before + secs);
        } else {
            assert_eq!(saved["status"], "error");
            assert!(due.is_none());
        }
        match status {
            409 => assert_eq!(saved["last_error"], CONTRACT_CHANGED),
            410 => assert_eq!(saved["last_error"], CURSOR_EXPIRED),
            _ => {}
        }
    }
}

#[test]
fn leased_cursor_follows_handoff_and_only_wakes_once() {
    let db = Store::open(":memory:").unwrap();
    let (active, config) = watch_fixture(&db);
    let row = db.install_watch(&active.run, "p1", &config).unwrap();
    let wid = row["watch_id"].as_str().unwrap();
    assert!(row.get("cursor").is_none() && row.get("binding").is_none());
    assert_eq!(db.install_watch(&active.run, "p1", &config).unwrap(), row);
    assert!(db.install_watch(&active.run, "p2", &config).is_err());
    assert!(
        db.control_watch("u", "reader", "report", wid, "pause", 2)
            .is_err()
    );
    assert!(
        db.control_watch("other", "reader", "report", wid, "pause", 1)
            .is_err()
    );
    let mut w = claim(&db, wid, "a");
    assert!(db.watch_frame(&mut w, "a", "c1", &event("1", 0)).unwrap());
    db.control_watch("u", "reader", "report", wid, "pause", 1)
        .unwrap();
    assert!(!db.watch_frame(&mut w, "a", "c2", &event("2", 3)).unwrap());
    db.control_watch("u", "reader", "report", wid, "resume", 2)
        .unwrap();
    let mut w = claim(&db, wid, "b");
    assert_eq!(w["cursor"], "c1");
    assert!(db.watch_frame(&mut w, "b", "c2", &event("2", 2)).unwrap());
    assert!(db.watch_frame(&mut w, "b", "c3", &event("2", 2)).unwrap());
    assert_eq!(w["collected"], 1);
    assert_eq!(
        db.list("u", "run", None).unwrap().as_array().unwrap().len(),
        1
    );
    db.finish(&active, "completed", json!({})).unwrap();
    let m = db
        .handoff_matter(
            "u",
            "reader",
            "report",
            &json!({"expected_revision":config["matter_revision"]}),
        )
        .unwrap();
    assert!(!db.watch_frame(&mut w, "b", "c4", &event("3", 5)).unwrap());
    assert!(!db.watch_frame(&mut w, "b", "c5", &event("4", 6)).unwrap());
    assert_eq!(db.deliver_waiting_matters(None).unwrap(), 1);
    assert_eq!(db.deliver_waiting_matters(None).unwrap(), 0);
    let row = db.watch_status("u", "reader", "report", wid).unwrap();
    assert_eq!(row["status"], "fulfilled");
    assert_eq!(row["woken"], 1);
    assert_eq!(row["ignored"], 1);
    let receipt = db
        .matter_receipt(
            "u",
            "reader",
            "report",
            field(&row, "last_event_id").unwrap(),
        )
        .unwrap();
    assert_eq!(receipt["session_id"], m["session_id"]);
    let run = db
        .get("u", "run", field(&receipt, "run_id").unwrap())
        .unwrap();
    assert_eq!(run["input"]["source"], "oi.event");
    assert_eq!(run["agent_snapshot"]["work_mode"], "matter");
    assert_eq!(run["input"]["source_event_id"], "3");
    assert!(
        run["input"]["content"]
            .as_str()
            .unwrap()
            .contains("previous_sample")
    );
}
