use super::*;
use crate::store::tests::setup;

fn sample(work: &Work) -> Value {
    let mut directory = vec![];
    for member in ["start", "get_operation"] {
        directory.push(json!({
            "source":"oi","id":format!("conn.inst.{member}"),"instance":"conn",
            "binding":{"transport":"http","instance_ref":"inst","member":member,
                "source":{"channel":"test","app":"sample","action":member}},
            "settings_revision":"settings","revision":"tool"
        }));
    }
    json!({"id":"receipt","run_id":work.run["id"],"session_id":work.run["session_id"],
        "status":"completed","tool_id":"conn.inst.start","binding":directory[0]["binding"],
        "binding_revision":"tool","oi_call_id":"call1","directory":directory,
        "result":{"isError":false,"content":[{"text":"PRIVATE-INVITATION"}],
            "structuredContent":{"operation_id":"op-1","status":"waiting","url":"PRIVATE-URL",
                "follow_up":{"action":"get_operation","operation_id":"op-1"}}}})
}

fn record(db: &Store, work: &Work, call: &Value) {
    db.tx(|c| {
        super::super::work::tool_history(c, "u", &work.run, call, &call["result"])?;
        Ok(())
    })
    .unwrap()
}

fn watches(db: &Store) -> Vec<Value> {
    db.read(|c| fetch_many(c, "SELECT doc FROM operation_watches", []))
        .unwrap()
}

fn expire(db: &Store) {
    db.tx(|c| {
        c.execute(
            "UPDATE operation_watches SET due=unixepoch()-1 WHERE due IS NOT NULL",
            [],
        )?;
        Ok(())
    })
    .unwrap()
}

#[test]
fn only_bound_receipts_and_matching_results_are_accepted() {
    let db = Store::open(":memory:").unwrap();
    let (sid, _, work) = setup(&db);
    let mut invalid = sample(&work);
    invalid["result"]["structuredContent"]["follow_up"]["session_id"] = json!("elsewhere");
    record(&db, &work, &invalid);
    for path in [
        "/instance",
        "/binding/instance_ref",
        "/binding/instance_peer",
        "/binding/source/channel",
        "/binding/source/app",
        "/binding/member",
        "/settings_revision",
    ] {
        let mut bad = sample(&work);
        bad["directory"][1]["binding"]["instance_peer"] = Value::Null;
        *bad["directory"][1].pointer_mut(path).unwrap() = json!("other");
        record(&db, &work, &bad);
    }
    assert!(watches(&db).is_empty());
    let good = sample(&work);
    record(&db, &work, &good);
    record(&db, &work, &good);
    assert_eq!(watches(&db).len(), 1);
    let w = &watches(&db)[0];
    assert!(!w.to_string().contains("PRIVATE"));
    assert!(
        !db.pending_events(200)
            .unwrap()
            .iter()
            .any(|v| v.to_string().contains("PRIVATE"))
    );
    assert!(
        db.history("u", &sid)
            .unwrap()
            .to_string()
            .contains("PRIVATE-INVITATION")
    );
    assert!(db.operation_state("other", &sid).is_err());
    let mut reply =
        json!({"isError":false,"structuredContent":{"operation_id":"op-2","status":"succeeded"}});
    assert_eq!(outcome(w, &reply), None);
    reply["structuredContent"]["operation_id"] = json!("op-1");
    for status in [
        "failed",
        "expired",
        "cancelled",
        "succeeded",
        "waiting",
        "running",
    ] {
        reply["structuredContent"]["status"] = json!(status);
        assert_eq!(outcome(w, &reply), Some(status));
    }
    reply["isError"] = json!(true);
    assert_eq!(outcome(w, &reply), None);
    db.finish(&work, "cancelled", json!({})).unwrap();
    assert!(!db.claim_watch(w, "stop").unwrap());
    assert_eq!(db.operation_state("u", &sid).unwrap()["pending"], 0);
}

#[test]
fn equivalent_tools_can_complete_in_reverse_order_without_changing_sessions() {
    let db = Store::open(":memory:").unwrap();
    let (first, _, initial) = setup(&db);
    record(&db, &initial, &sample(&initial));
    db.finish(&initial, "completed", json!({})).unwrap();

    let second = db
        .create_session("u", json!({"agent_id":"reader"}))
        .unwrap();
    let input = db
        .post_event("u", json!({"content":"separate request"}), None)
        .unwrap();
    db.deliver(
        "u",
        field(&input, "id").unwrap(),
        json!({"target":{"session_id":second["id"]},"action":"start_run"}),
        None,
    )
    .unwrap();
    let other = db.claim("other", 90).unwrap().unwrap();
    let mut call = sample(&other);
    // Rediscovering the same operation cannot redirect it to another Session.
    record(&db, &other, &call);
    assert_eq!(watches(&db).len(), 1);
    // A different OI instance may legitimately use the very same opaque ID.
    for t in call["directory"].as_array_mut().unwrap() {
        t["binding"]["instance_ref"] = json!("another");
        t["id"] = json!(t["id"].as_str().unwrap().replace(".inst.", ".another."));
    }
    call["tool_id"] = call["directory"][0]["id"].clone();
    call["binding"] = call["directory"][0]["binding"].clone();
    call["parent_id"] = json!("code-mode");
    call["result"] = call["result"]["structuredContent"].clone();
    record(&db, &other, &call);
    let mut parent = call.clone();
    parent["id"] = json!("code-mode");
    parent["tool_id"] = json!("code_exec");
    parent["result"] = json!({"text":"nested PRIVATE-INVITATION"});
    record(&db, &other, &parent);
    assert!(
        !db.pending_events(200)
            .unwrap()
            .iter()
            .any(|e| e.to_string().contains("PRIVATE"))
    );
    db.finish(&other, "completed", json!({})).unwrap();
    let rows = watches(&db);
    assert_eq!(rows.len(), 2);
    for (sid, expected) in [
        (field(&second, "id").unwrap(), "failed"),
        (&first, "succeeded"),
    ] {
        let row = rows.iter().find(|w| w["session_id"] == sid).unwrap();
        assert!(db.claim_watch(row, "test").unwrap());
        assert!(db.settle_watch(row, "test", Some(expected), None).unwrap());
        let run = db.claim("fixture", 90).unwrap().unwrap();
        assert_eq!(run.run["session_id"], sid);
        assert_eq!(run.run["input"]["source_run_id"], row["run_id"]);
        assert_eq!(run.run["input"]["status"], expected);
        db.finish(&run, "completed", json!({})).unwrap();
    }
}

#[test]
fn a_busy_session_and_stale_lease_do_not_split_or_repeat_delivery() {
    let db = Store::open(":memory:").unwrap();
    let (sid, _, work) = setup(&db);
    record(&db, &work, &sample(&work));
    let w = &watches(&db)[0];
    assert!(!db.claim_watch(w, "too-early").unwrap());
    db.finish(&work, "completed", json!({})).unwrap();
    expire(&db);
    assert!(db.claim_watch(w, "first").unwrap());
    assert!(!db.claim_watch(w, "contender").unwrap());
    expire(&db);
    assert!(db.claim_watch(w, "second").unwrap());
    assert!(
        !db.settle_watch(w, "first", Some("succeeded"), None)
            .unwrap()
    );
    assert!(!db.settle_watch(w, "second", None, None).unwrap());
    assert_eq!(db.operation_state("u", &sid).unwrap()["unavailable"], true);
    let next = db
        .post_event("u", json!({"content":"later"}), None)
        .unwrap();
    db.deliver(
        "u",
        field(&next, "id").unwrap(),
        json!({
        "action":"start_run","target":{"session_id":sid}}),
        None,
    )
    .unwrap();
    let busy = db.claim("other", 90).unwrap().unwrap();
    expire(&db);
    let w = &watches(&db)[0];
    assert!(db.claim_watch(w, "third").unwrap());
    assert!(!db.settle_watch(w, "third", Some("expired"), None).unwrap());
    assert_eq!(
        db.list("u", "run", Some(&sid))
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    db.finish(&busy, "completed", json!({})).unwrap();
    expire(&db);
    let w = &watches(&db)[0];
    assert_eq!(w["status"], "expired");
    assert!(db.claim_watch(w, "last").unwrap());
    assert!(db.settle_watch(w, "last", Some("expired"), None).unwrap());
    assert!(!db.settle_watch(w, "last", Some("expired"), None).unwrap());
    let resumed = db.claim("reader", 90).unwrap().unwrap().run;
    assert_eq!(resumed["input"]["type"], COMPLETION);
    assert_eq!(resumed["input"]["source_run_id"], work.run["id"]);
    assert_eq!(resumed["input"]["status"], "expired");
    assert_eq!(resumed["session_id"], sid);
    assert_eq!(resumed["agent_id"], "reader");
    assert_eq!(db.operation_state("u", &sid).unwrap()["pending"], 0);
}

#[test]
fn pending_operation_follows_only_the_current_matter_session() {
    let db = Store::open(":memory:").unwrap();
    let (sid, _, work) = setup(&db);
    record(&db, &work, &sample(&work));
    db.finish(&work, "completed", json!({})).unwrap();
    db.bind_matter(
        "u",
        "reader",
        &json!({"session_id":sid,"matter_id":"release","title":"Release","goal":"Wait for result"}),
    )
    .unwrap();
    expire(&db);
    let initial = &watches(&db)[0];
    assert!(db.claim_watch(initial, "before").unwrap());
    let swapped = db
        .handoff_matter("u", "reader", "release", &json!({"expected_revision":1}))
        .unwrap();
    assert!(
        !db.settle_watch(initial, "before", Some("succeeded"), None)
            .unwrap()
    );
    let again = db
        .handoff_matter("u", "reader", "release", &json!({"expected_revision":2}))
        .unwrap();
    let new = field(&again, "session_id").unwrap();
    assert_ne!(swapped["session_id"], new);
    assert_eq!(db.operation_state("u", &sid).unwrap()["pending"], 0);
    assert_eq!(db.operation_state("u", new).unwrap()["pending"], 1);
    let w = &watches(&db)[0];
    assert_eq!(w["origin_session_id"], sid);
    assert!(db.claim_watch(w, "after").unwrap());
    assert!(
        db.settle_watch(w, "after", Some("succeeded"), None)
            .unwrap()
    );
    let resumed = db.claim("reader", 90).unwrap().unwrap().run;
    assert_eq!(resumed["session_id"], new);
    assert_eq!(resumed["matter_id"], "release");
    assert_eq!(resumed["input"]["source_run_id"], work.run["id"]);
    assert_eq!(db.operation_state("u", new).unwrap()["pending"], 0);
}
