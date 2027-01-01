use super::*;

fn seed() -> Store {
    let store = Store::open(":memory:").unwrap();
    store
        .bind_matter(
            "u",
            "a",
            &json!({"matter_id":"m","title":"First","goal":"private text"}),
        )
        .unwrap();
    store
        .bind_matter(
            "u",
            "a",
            &json!({"matter_id":"n","title":"Second","goal":"private text"}),
        )
        .unwrap();
    store
}

#[test]
fn counts_transfers_once_and_attributes_wakeups_without_billing_filtered_events() {
    let store = seed();
    let empty = store.agent_usage("u", "a", Some("m"), None, None).unwrap();
    assert_eq!(empty["tokens"]["total"], 0);
    assert!(empty["cache"]["hit_rate"].is_null());
    store
        .tx(|db| {
            let watch = json!({
                "ignored":12, "collected":9, "woken":1,
                "status":"fulfilled", "pending_sample":"private text"
            });
            for (id, mid) in [("w", "m"), ("unrelated", "n")] {
                db.execute(
                    "INSERT INTO matter_watches(id,owner,agent,mid,doc) VALUES(?,'u','a',?,?)",
                    params![id, mid, watch.to_string()],
                )?;
            }
            for (rid, mid, source, kind) in [
                ("route", "n", "user", "user.message"),
                ("reply", "m", "loom", "matter.transfer"),
                ("notify", "m", "oi.event", "oi.event.received"),
                ("timer", "m", "loom", "wakeup.due"),
                ("finished", "m", "loom", "external.operation_finished"),
            ] {
                let mut run = json!({
                    "agent_id":"a","status":"completed","admitted_us":1000,"finished_us":2000,
                    "matter_id":mid,"input":{"source":source,"type":kind,"content":"private text"}
                });
                if rid == "route" {
                    run["transferred_to"] = json!("m");
                }
                if rid == "timer" {
                    // Direct delivery can carry only its frozen admission binding.
                    run["matter_id"] = Value::Null;
                    run["agent_snapshot"] = json!({"_matter":{"matter_id":mid}});
                }
                create(db, "u", "run", rid, Some("s"), run)?;
                let call = json!({
                    "status":"completed","usage":{"prompt_tokens":30,"completion_tokens":10,
                        "prompt_cache_hit_tokens":20,"provider_debug":"private text"}
                });
                create(db, "u", "model_call", &format!("call-{rid}"), Some(rid), call)?;
            }
            let retry = json!({
                "status":"completed","provider_attempts":3,
                "rejected_usage":[{"prompt_tokens":50,"completion_tokens":5,"prompt_cache_miss_tokens":10}],
                "usage":{"prompt_tokens":20,"completion_tokens":10,"prompt_cache_hit_tokens":100}
            });
            create(db, "u", "model_call", "retry", Some("notify"), retry)?;
            let preflight = json!({"status":"failed","preflight_only":true});
            create(db, "u", "model_call", "preflight", Some("notify"), preflight)?;
            Ok(())
        })
        .unwrap();
    let all = store.agent_usage("u", "a", Some("m"), None, None).unwrap();
    assert_eq!(all["runs"].as_array().unwrap().len(), 5);
    assert_eq!(all["runs"][1]["trigger_kind"], "transfer");
    assert_eq!(all["runs"][2]["trigger_kind"], "oi_event");
    assert_eq!(all["runs"][3]["trigger_kind"], "timer");
    assert_eq!(all["runs"][4]["trigger_kind"], "operation");
    assert_eq!(all["calls"], json!({"total":8,"reported":7}));
    assert_eq!(all["tokens"]["total"], 285);
    assert_eq!(
        all["watch_activity"],
        json!({"ignored":12,"collected":9,"woken":1})
    );
    assert_eq!(all["automatic"]["tokens"]["total"], 205);
    assert_eq!(all["automatic"]["calls"], json!({"total":6,"reported":5}));
    assert_eq!(
        all["cache"],
        json!({"hit_tokens":140,"miss_tokens":60,"sampled_calls":6,"hit_rate":0.7})
    );
    assert!(!all.to_string().contains("private text"));
    assert_eq!(
        store.agent_usage("u", "a", Some("n"), None, None).unwrap()["tokens"]["total"],
        0
    );
    assert!(matches!(
        store.agent_usage("other", "a", Some("m"), None, None),
        Err(StoreError::NotFound)
    ));
    let day = store
        .agent_usage("u", "a", None, Some(0), Some(i64::MAX))
        .unwrap();
    assert_eq!(day["tokens"], all["tokens"]);
    assert_eq!(day["automatic"], all["automatic"]);
    assert_eq!(day["matters"].as_array().unwrap().len(), 1);
    assert_eq!(day["matters"][0]["tokens"], all["tokens"]);
    assert_eq!(day["matters"][0]["automatic"], all["automatic"]);
}

#[test]
fn splits_midnight_by_call_and_keeps_suggestions_outside_the_matter() {
    let store = seed();
    let sid = store.matters("u", "a", Some("m")).unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .tx(|db| {
            create(
                db,
                "u",
                "run",
                "r",
                Some(&sid),
                json!({"agent_id":"a","matter_id":"m",
            "status":"completed","admitted_us":1000,"finished_us":2000}),
            )?;
            for (id, kind, parent, created_at, tokens) in [
                ("reply", "model_call", "r", 99, 4),
                ("late", "compaction_call", "r", 100, 9),
                ("sample", "suggestion_usage", &sid, 100, 2),
            ] {
                let mut call = create(
                    db,
                    "u",
                    kind,
                    id,
                    Some(parent),
                    json!({"status":"completed","usage":{"total_tokens":tokens}}),
                )?;
                call["created_at"] = json!(created_at);
                save(db, kind, &call)?;
            }
            Ok(())
        })
        .unwrap();
    let all = store.agent_usage("u", "a", Some("m"), None, None).unwrap();
    assert_eq!(all["tokens"]["total"], 13);
    assert_eq!(all["suggestions"]["calls"]["total"], 0);
    let before = store
        .agent_usage("u", "a", None, Some(98001), Some(100000))
        .unwrap();
    assert_eq!(before["tokens"]["total"], 4);
    let after = store
        .agent_usage("u", "a", None, Some(100000), Some(100001))
        .unwrap();
    assert_eq!(after["tokens"]["total"], 11);
    assert_eq!(after["suggestions"]["tokens"]["total"], 2);
    assert_eq!(after["matters"][0]["tokens"]["total"], 9);
    assert!(after["matters"][1]["matter_id"].is_null());
    assert_eq!(after["matters"][1]["tokens"]["total"], 2);
}

#[test]
fn counts_only_the_actual_branch_call_against_its_original_matter() {
    let store = seed();
    store
        .tx(|db| {
            db.execute(
                "INSERT INTO context_forks(child_sid,owner,agent,parent_sid,parent_run,mid,gid,op,ordinal,rid,expires,route)
                 VALUES('branch','u','a','s','parent','m','g','fork',0,'child',1,'promoted')",
                [],
            )?;
            let run=json!({"agent_id":"a","status":"completed","admitted_us":1000,"finished_us":2000});
            create(db, "u", "run", "child", Some("branch"), run)?;
            let call=json!({"status":"completed","usage":{"total_tokens":7}});
            create(db, "u", "model_call", "q", Some("child"), call)?;
            Ok(())
        })
        .unwrap();
    let all = store.agent_usage("u", "a", Some("m"), None, None).unwrap();
    assert_eq!(all["tokens"]["total"], 7);
    let day = store
        .agent_usage("u", "a", None, Some(0), Some(i64::MAX))
        .unwrap();
    assert_eq!(day["matters"][0]["matter_id"], "m");
    assert_eq!(day["tokens"], all["tokens"]);
}

#[test]
fn lifetime_total_is_not_limited_by_work_feed_page_size() {
    let store = seed();
    store
        .tx(|db| {
            for n in 0..153 {
                let id = format!("r{n}");
                create(
                    db,
                    "u",
                    "run",
                    &id,
                    Some("s"),
                    json!({"agent_id":"a","matter_id":"m",
                "status":"completed","admitted_us":1000,"finished_us":2000}),
                )?;
                create(
                    db,
                    "u",
                    "model_call",
                    &format!("q{n}"),
                    Some(&id),
                    json!({"status":"completed","usage":{"total_tokens":1}}),
                )?;
            }
            Ok(())
        })
        .unwrap();
    let all = store.agent_usage("u", "a", Some("m"), None, None).unwrap();
    assert_eq!(all["runs"].as_array().unwrap().len(), 153);
    assert_eq!(all["tokens"]["total"], 153);
    assert_eq!(all["runs"][152]["run_id"], "r152");
}
