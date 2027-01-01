use super::*;
fn setup() -> (Store, Work, Value) {
    let db = Store::open(":memory:").unwrap();
    let (_, _, w) = crate::store::tests::setup(&db);
    db.finish(&w, "completed", json!({"output":"done"}))
        .unwrap();
    db.tx(|c| {
        let a = json!({"owner":"u","id":"reader","revision":"13","work_mode":"matter"});
        c.execute(
            "INSERT INTO catalog_versions VALUES('agent','reader','13',?)",
            [a.to_string()],
        )?;
        c.execute(
            "UPDATE catalog_current SET rev='13' WHERE kind='agent' AND id='reader'",
            [],
        )?;
        record_agent_prompt(c, &a)
    })
    .unwrap();
    db.post_work(
        "u",
        "reader",
        &json!({"content":"build a ledger"}),
        "ask",
        None,
    )
    .unwrap();
    let w = db.claim("test", 120).unwrap().unwrap();
    let m=call(&db,&w,"dispatch",json!({"operation":"start_matter","title":"ledger","goal":"build","completion_condition":"tests pass","evidence_refs":[]})).unwrap();
    (db, w, m)
}
fn call(db: &Store, w: &Work, action: &str, args: Value) -> Result<Value> {
    let req = db.record_call(
        w,
        "tool_call",
        json!({"tool_id":format!("remote_agent.{action}"),"arguments":args}),
    )?;
    let cid = field(&req, "id")?;
    let res = db.matter_tool(w, cid, None)?;
    assert_eq!(res, db.matter_tool(w, cid, None)?);
    Ok(res)
}
fn settings(enabled: bool, revision: i64) -> Value {
    json!({"expected_revision":revision,"enabled":enabled,"earliest_minutes":1,"latest_minutes":5})
}
fn force(db: &Store, kind: &str) {
    db.tx(|c| {
        assert_eq!(
            c.execute(
                "UPDATE wakeups SET due=unixepoch()-1 WHERE json_extract(doc,'$.matter_kind')=?",
                [kind]
            )?,
            1
        );
        Ok(())
    })
    .unwrap()
}
fn propose(db: &Store, w: &Work) {
    call(
        db,
        w,
        "control",
        json!({"operation":"arrange","next":"verify ledger"}),
    )
    .unwrap();
    assert_eq!(db.goal_matter_state(w).unwrap()["arranged"], true);
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
}
#[test]
fn only_success_commits_arrangement_and_handoff_keeps_one_wake_and_goal() {
    let (db, w, m) = setup();
    let mid = m["matter_id"].as_str().unwrap();
    let run = db.get("u", "run", w.run["id"].as_str().unwrap()).unwrap();
    assert_eq!(run["goal"]["completion_condition"], "tests pass");
    propose(&db, &w);
    db.finish(&w,"completed",json!({"matter_yield":true,"recent_host_tools":["write"],"disclosed_host_tools":["read","write"]})).unwrap();
    let pending = db.matters("u", "reader", Some(mid)).unwrap();
    assert_eq!(pending["next"], "verify ledger");
    let new = db
        .handoff_matter(
            "u",
            "reader",
            mid,
            &json!({"expected_revision":pending["revision"]}),
        )
        .unwrap();
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 1);
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    let resumed = db.claim("test", 120).unwrap().unwrap();
    assert_eq!(resumed.run["session_id"], new["session_id"]);
    assert_eq!(resumed.run["goal"], run["goal"]);
    assert_eq!(
        resumed.run["disclosed_host_tools"],
        json!(["write", "read"])
    );
    assert_eq!(resumed.run["input"]["type"], CONTINUE);
    assert!(resumed.run["delivery_contract"].is_null());
    db.send_direct_message(
        &resumed,
        &json!({"to":"owner","content":"ready"}),
        "send-final",
    )
    .unwrap();
    db.finish(
        &resumed,
        "completed",
        json!({"goal_completed":true,"goal_evidence":"3 tests","output":"private completion trace"}),
    )
    .unwrap();
    let done = db.matters("u", "reader", Some(mid)).unwrap();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["evidence"], "3 tests");
    assert!(done["due_at"].is_null());
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    let feed = db.work_feed("u", "reader", None, false).unwrap();
    assert_eq!(feed["items"].as_array().unwrap().len(), 2);
    assert_eq!(feed["items"][1]["automatic"], true);
    assert_eq!(feed["items"][1]["content"], "ready");
}
#[test]
fn cancellation_pause_failure_and_new_input_win_over_arrangements() {
    for status in ["cancelled", "failed"] {
        let (db, w, _) = setup();
        propose(&db, &w);
        db.finish(&w, status, json!({})).unwrap();
        assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
        assert!(db.initiative("u", "reader", None).unwrap()["main_id"].is_null());
    }
    for before in [true, false] {
        let (db, w, m) = setup();
        let mid = m["matter_id"].as_str().unwrap();
        propose(&db, &w);
        if !before {
            db.finish(&w, "completed", json!({})).unwrap();
        }
        let r = db.matters("u", "reader", Some(mid)).unwrap()["revision"]
            .as_i64()
            .unwrap();
        db.set_matter_status("u", "reader", mid, "paused", r)
            .unwrap();
        if before {
            db.finish(&w, "completed", json!({})).unwrap();
        }
        assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
        let m = db.matters("u", "reader", Some(mid)).unwrap();
        assert_eq!(m["status"], "paused");
        assert!(m["due_at"].is_null());
    }
    let (db, w, m) = setup();
    propose(&db, &w);
    db.finish(&w, "completed", json!({})).unwrap();
    db.post_work(
        "u",
        "reader",
        &json!({"content":"changed","matter_id":m["matter_id"]}),
        "change",
        None,
    )
    .unwrap();
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    let w = db.claim("test", 120).unwrap().unwrap();
    assert_eq!(w.run["previous_plan"], "verify ledger");
}
#[test]
fn private_review_can_resume_gap_without_extra_user_or_reply_and_never_replays_it() {
    let (db, w, m) = setup();
    db.finish(&w, "completed", json!({"output":"partial"}))
        .unwrap();
    let init = db.initiative("u", "reader", None).unwrap();
    assert_eq!(init["gaps"][0]["matter_id"], m["matter_id"]);
    force(&db, REVIEW);
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 1);
    let main = db.claim("test", 120).unwrap().unwrap();
    assert_eq!(main.run["input"]["type"], REVIEW);
    assert_eq!(main.run["matter_id"], init["main_id"]);
    assert_ne!(main.run["session_id"], w.run["session_id"]);
    let resume = json!({"operation":"resume_matter","matter_id":m["matter_id"],"expected_revision":init["gaps"][0]["revision"],"instruction":"verify tests"});
    call(&db, &main, "dispatch", resume.clone()).unwrap();
    assert!(call(&db, &main, "dispatch", resume).is_err());
    db.finish(&main, "completed", json!({"output":"private"}))
        .unwrap();
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 1);
    let resumed = db.claim("test", 120).unwrap().unwrap();
    assert_eq!(resumed.run["matter_id"], m["matter_id"]);
    assert_eq!(resumed.run["input"]["type"], CONTINUE);
    db.finish(&resumed, "completed", json!({"output":"result"}))
        .unwrap();
    let after = db.initiative("u", "reader", None).unwrap();
    assert_eq!(after["gaps"], json!([]));
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    let feed = db.work_feed("u", "reader", None, false).unwrap();
    assert_eq!(feed["matters"].as_array().unwrap().len(), 1);
    assert!(!feed["items"].to_string().contains("private"));
}
#[test]
fn quiet_windows_stretch_and_personal_work_has_no_user_conversation() {
    let (db, w, _) = setup();
    db.finish(
        &w,
        "completed",
        json!({"goal_completed":true,"goal_evidence":"all tests pass","output":"done"}),
    )
    .unwrap();
    let init = db.initiative("u", "reader", None).unwrap();
    let mid = field(&init, "main_id").unwrap();
    let mut last = init.clone();
    for minutes in [480, 960, 1440, 1440] {
        assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
        db.tx(|c| {
            let mut m = lookup(c, "u", "reader", mid)?;
            m["initiative"]["earliest_at"] = json!(0);
            workflow::persist(c, "u", &m)
        })
        .unwrap();
        force(&db, REVIEW);
        assert_eq!(db.deliver_due_wakeups(None).unwrap(), 1);
        let main = db.claim("test", 120).unwrap().unwrap();
        assert_eq!(main.run["input"]["type"], REVIEW);
        let view = db.initiative("u", "reader", None).unwrap();
        let delay = view["latest_at"].as_i64().unwrap() - view["last_review_at"].as_i64().unwrap();
        assert!((minutes * 60000..=minutes * 60000 + 2000).contains(&delay));
        if last["idle"] == 3 {
            let child=call(&db,&main,"dispatch",json!({"operation":"start_matter","placement":"separate","title":"private idea","goal":"review notes","evidence_refs":[]})).unwrap();
            assert_eq!(child["receipt"]["state"], "accepted");
            assert!(child["receipt"].get("run_id").is_none());
            assert_eq!(child["receipt"]["event_id"], main.run["input"]["id"]);
            let own = db.claim("test", 120).unwrap().unwrap();
            assert_eq!(own.run["matter_id"], child["matter_id"]);
            assert!(own.run["delivery_contract"].is_null());
            assert_eq!(
                db.get("u", "session", field(&own.run, "session_id").unwrap())
                    .unwrap()["work_session"],
                true
            );
            db.finish(
                &own,
                "completed",
                json!({"goal_completed":true,"goal_evidence":"reviewed","output":"private idea"}),
            )
            .unwrap();
        }
        db.finish(&main, "completed", json!({"output":"private review"}))
            .unwrap();
        last = view;
    }
    let feed = db.work_feed("u", "reader", None, false).unwrap();
    assert_eq!(feed["matters"].as_array().unwrap().len(), 1);
    assert!(!feed["items"].to_string().contains("private"));
}
#[test]
fn no_idle_spin_owner_pause_and_one_takeover_win() {
    let (db, w, _) = setup();
    let first = db
        .initiative("u", "reader", Some(&settings(true, 0)))
        .unwrap();
    assert_eq!(
        first["latest_at"].as_i64().unwrap() - first["earliest_at"].as_i64().unwrap(),
        240000
    );
    assert!(
        db.initiative("u", "reader", Some(&settings(true, 0)))
            .is_err()
    );
    force(&db, REVIEW);
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    db.initiative("u", "reader", Some(&settings(false, 1)))
        .unwrap();
    propose(&db, &w);
    db.finish(&w, "completed", json!({})).unwrap();
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 1);
    let next = db.claim("test", 120).unwrap().unwrap();
    assert!(call(&db,&next,"control",json!({"operation":"review","earliest_minutes":1,"latest_minutes":2,"expected_revision":2})).is_err());
    db.initiative("u", "reader", Some(&settings(true, 2)))
        .unwrap();
    db.tx(|c|{
        let mut a=prompt::agent_for_run(c,"u","reader",None)?.0;
        a["matter"]=json!({"main_id":first["main_id"],"review_owner":"one"});
        c.execute("UPDATE catalog_versions SET document=? WHERE kind='agent' AND id='reader' AND rev='13'",[a.to_string()])?;
        Ok(())
    }).unwrap();
    force(&db, REVIEW);
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    let view = db.initiative("u", "reader", None).unwrap();
    assert_eq!(view["owner"], "one");
    assert!(view["latest_at"].is_null());
    assert!(
        db.initiative("u", "reader", Some(&settings(true, 3)))
            .is_err()
    );
}
#[test]
fn waiting_is_quiet_and_repeating_the_same_next_step_backs_off() {
    let (db, w, m) = setup();
    let mid = m["matter_id"].as_str().unwrap();
    db.set_matter_status(
        "u",
        "reader",
        mid,
        "waiting_user",
        m["revision"].as_i64().unwrap(),
    )
    .unwrap();
    assert!(db.goal_matter_state(&w).unwrap()["status"] == "waiting_user");
    db.finish(&w, "completed", json!({"output":"missing data"}))
        .unwrap();
    assert_eq!(
        db.initiative("u", "reader", None).unwrap()["gaps"],
        json!([])
    );
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
    let (db, w, _) = setup();
    propose(&db, &w);
    db.finish(&w, "completed", json!({})).unwrap();
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 1);
    let w = db.claim("test", 120).unwrap().unwrap();
    propose(&db, &w);
    db.finish(&w, "completed", json!({})).unwrap();
    assert_eq!(db.deliver_due_wakeups(None).unwrap(), 0);
}
