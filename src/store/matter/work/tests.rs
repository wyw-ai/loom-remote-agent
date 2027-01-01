use super::*;

#[test]
fn reclaimed_run_replays_the_same_receipt_and_rejects_expired_writers() -> Result<()> {
    let (db, first) = setup("session")?;
    let args = json!({"to":"owner","content":"hello"});
    let sent = db.send_direct_message(&first, &args, "tool-call")?;
    db.tx(|c| {
        c.execute(
            "UPDATE workq SET expires=unixepoch()-1 WHERE run_id=?",
            [field(&first.run, "id")?],
        )?;
        Ok(())
    })?;
    let resumed = db.claim("second", 120)?.unwrap();
    assert_eq!(resumed.run["id"], first.run["id"]);
    assert!(matches!(
        db.send_direct_message(&first, &args, "late"),
        Err(StoreError::StaleLease)
    ));
    assert_eq!(db.send_direct_message(&resumed, &args, "tool-call")?, sent);
    assert_eq!(
        db.work_feed("u", "reader", None, false)?["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    Ok(())
}

#[test]
fn direct_quotes_require_the_same_agent_and_private_occasion() -> Result<()> {
    let (db, outside) = setup("matter")?;
    let external = db.tx(|c| {
        let a = json!({"owner":"u","id":"other","revision":"1","work_mode":"matter"});
        c.execute(
            "INSERT INTO catalog_versions VALUES('agent','other','1',?)",
            [a.to_string()],
        )?;
        c.execute(
            "INSERT INTO catalog_current VALUES('agent','other','1')",
            [],
        )?;
        record_agent_prompt(c, &a)?;
        let mut m = bind(
            c,
            "u",
            "reader",
            &json!({"matter_id":"external","title":"other","goal":"other"}),
        )?;
        stamp(c, "u", &mut m, "external", "unrelated")?;
        Ok(m)
    })?;
    let secret = db.post_work(
        "u",
        "other",
        &json!({"content":"other's question"}),
        "request",
        None,
    )?;
    let fake = json!({"content":"test","reply_to":secret["message_id"]});
    assert!(db.post_work("u", "reader", &fake, "reply", None).is_err());
    assert!(
        db.post_work(
            "u",
            "reader",
            &json!({"content":"test","matter_id":external["matter_id"]}),
            "reply",
            None
        )
        .is_err()
    );
    assert!(
        db.send_direct_message(
            &outside,
            &json!({"to":"owner","content":"test","reply_to":secret["message_id"]}),
            "send"
        )
        .is_err()
    );
    assert_eq!(
        db.work_feed("u", "reader", None, false)?["items"],
        json!([])
    );
    let mut run = outside.run.clone();
    run["session_id"] = external["session_id"].clone();
    assert_eq!(db.direct_context(&run)?, None);
    Ok(())
}

fn setup(mode: &str) -> Result<(Store, Work)> {
    let db = Store::open(":memory:")?;
    let (_, _, w) = crate::store::tests::setup(&db);
    db.tx(|c| {
        let agent = json!({"owner":"u","id":"reader","revision":"13","work_mode":mode});
        c.execute(
            "INSERT INTO catalog_versions VALUES('agent','reader','13',?)",
            [agent.to_string()],
        )?;
        c.execute(
            "UPDATE catalog_current SET rev='13' WHERE kind='agent' AND id='reader'",
            [],
        )?;
        record_agent_prompt(c, &agent)
    })?;
    Ok((db, w))
}

#[test]
fn quick_reply_stays_with_the_reception_that_asked() -> Result<()> {
    let (db, other) = setup("matter")?;
    db.finish(&other, "completed", json!({}))?;
    let send = |msg: &str| db.post_work("u", "reader", &json!({"content":msg}), msg, None);
    let first = send("check progress")?;
    let work = db.claim("test", 120)?.unwrap();
    let row = db.request_tool(
        &work.run,
        &json!({"ref":"admin","members":["remote_agent.track"],"reason":"progress"}),
    )?;
    assert_eq!(row["pending"], true);
    db.send_direct_message(
        &work,
        &json!({"to":"owner","content":"Allow progress checks?"}),
        "ask",
    )?;
    let second = send("yes")?;
    assert_eq!(first["session_id"], second["session_id"]);
    assert_eq!(first["matter_id"], second["matter_id"]);
    assert!(db.claim("test2", 120)?.is_none());
    db.finish(&work, "completed", json!({}))?;
    assert_eq!(db.deliver_waiting_matters(None)?, 1);
    let reply = db.claim("test", 120)?.unwrap();
    assert_eq!(reply.run["session_id"], first["session_id"]);
    assert_eq!(
        db.reply_context(&reply.run)?.pending[0]["request_id"],
        row["request_id"]
    );
    Ok(())
}

#[test]
fn direct_messages_are_explicit_scoped_and_independently_acknowledged() -> Result<()> {
    let (db, external) = setup("session")?;
    let ask = json!({"content":"private question"});
    let input = db.post_work("u", "reader", &ask, "question", None)?;
    assert_eq!(input, db.post_work("u", "reader", &ask, "question", None)?);
    assert!(
        db.post_work(
            "u",
            "reader",
            &json!({"content":"changed"}),
            "question",
            None
        )
        .is_err()
    );
    assert_ne!(input["session_id"], external.run["session_id"]);
    assert_eq!(db.direct_context(&external.run)?, None);
    let proactive = json!({"to":"owner","content":"FYI"});
    db.send_direct_message(&external, &proactive, "proactive")?;
    db.finish(&external, "completed", json!({"output":"hidden"}))?;
    let w = db.claim("test", 120)?.unwrap();
    let context = db.direct_context(&w.run)?.unwrap();
    assert_eq!(context["current_message_id"], input["message_id"]);
    assert_eq!(context["recent"][0]["content"], "private question");
    let args = json!({"to":"owner","content":"one","reply_to":input["message_id"]});
    for bad in [
        json!({"content":"missing"}),
        json!({"to":"stranger","content":"no"}),
        json!({"to":"owner","content":"bad quote","reply_to":"fake"}),
    ] {
        assert!(db.send_direct_message(&w, &bad, "first").is_err());
    }
    let first = db.send_direct_message(&w, &args, "first")?;
    assert_eq!(first, db.send_direct_message(&w, &args, "first")?);
    assert!(db.send_direct_message(&w, &proactive, "first").is_err());
    let second = db.send_direct_message(
        &w,
        &json!({"to":"owner","content":"two","end_turn":true}),
        "second",
    )?;
    db.finish(&w, "completed", json!({"output":"hidden as well"}))?;
    assert!(db.send_direct_message(&w, &args, "late").is_err());
    let feed = db.work_feed("u", "reader", None, false)?;
    assert_eq!(feed["items"].as_array().unwrap().len(), 4);
    assert_eq!(feed["items"][1]["content"], "FYI");
    assert!(feed["items"][1].get("session_id").is_none());
    assert_eq!(feed["items"][2]["quote"]["content"], "private question");
    assert_eq!(feed["items"][3]["content"], "two");
    assert_eq!(feed["unread"], 3);
    assert_eq!(
        db.direct_inbox("u")?["items"][0]["message_id"],
        second["message_id"]
    );
    assert_eq!(db.direct_inbox("another")?["items"], json!([]));
    let mark = |owner, agent, msg: &Value| {
        db.read_direct_messages(owner, agent, field(msg, "message_id")?)
    };
    assert!(mark("another", "reader", &second).is_err());
    assert!(mark("u", "another", &second).is_err());
    assert_eq!(mark("u", "reader", &first)?["unread"], 1);
    assert_eq!(mark("u", "reader", &input)?["unread"], 1);
    assert_eq!(db.direct_inbox("u")?["items"][0]["unread"], 1);
    assert_eq!(mark("u", "reader", &second)?["unread"], 0);
    Ok(())
}

#[test]
fn quote_follows_claim_and_handoff_not_the_latest_run() -> Result<()> {
    let (db, other) = setup("matter")?;
    db.finish(&other, "completed", json!({}))?;
    let ask = db.post_work("u", "reader", &json!({"content":"build"}), "request", None)?;
    let w = db.claim("test", 120)?.unwrap();
    let early = db.send_direct_message(&w, &json!({"to":"owner","content":"starting"}), "sent")?;
    let req = db.record_call(&w,"tool_call",json!({"tool_id":"remote_agent.dispatch","arguments":{"operation":"start_matter","title":"ledger","goal":"build","evidence_refs":[]}}))?;
    let m = db.matter_tool(&w, field(&req, "id")?, None)?;
    let mid = field(&m, "matter_id")?;
    db.finish(&w, "completed", json!({"output":"do not show"}))?;
    let feed = db.work_feed("u", "reader", Some(mid), false)?;
    assert_eq!(feed["items"][0]["message_id"], ask["message_id"]);
    assert_eq!(feed["items"][1]["message_id"], early["message_id"]);
    let state = db.matters("u", "reader", Some(mid))?;
    let next = db.handoff_matter(
        "u",
        "reader",
        mid,
        &json!({"expected_revision":state["revision"]}),
    )?;
    let later = db.post_work(
        "u",
        "reader",
        &json!({"content":"unrelated"}),
        "other",
        None,
    )?;
    assert_ne!(later["matter_id"], m["matter_id"]);
    let follow = db.post_work(
        "u",
        "reader",
        &json!({"content":"how far?","reply_to":early["message_id"]}),
        "follow",
        None,
    )?;
    assert_eq!(follow["matter_id"], m["matter_id"]);
    assert_eq!(follow["session_id"], next["session_id"]);
    let run = db.get("u", "run", field(&follow, "run_id")?)?;
    assert_eq!(
        db.direct_context(&run)?.unwrap()["quote"]["content"],
        "starting"
    );
    Ok(())
}

#[test]
fn delegated_input_keeps_its_address_and_queue_through_migration() -> Result<()> {
    let (db, other) = setup("matter")?;
    db.finish(&other, "completed", json!({}))?;
    let input = db.post_work("u", "reader", &json!({"content":"start"}), "first", None)?;
    let source = db.claim("one", 120)?.unwrap();
    let request = db.record_call(
        &source,
        "tool_call",
        json!({
            "tool_id":"remote_agent.dispatch","arguments":{"operation":"start_matter",
            "placement":"separate","title":"ledger","goal":"build","evidence_refs":[]}
        }),
    )?;
    let m = db.matter_tool(&source, field(&request, "id")?, None)?;
    db.finish(
        &source,
        "completed",
        json!({"output":"private coordination"}),
    )?;
    let recipient = db.claim("two", 120)?.unwrap();
    assert_eq!(
        db.direct_context(&recipient.run)?.unwrap()["current_message_id"],
        input["message_id"]
    );
    let queued = db.post_work(
        "u",
        "reader",
        &json!({"content":"follow","reply_to_event_id":input["message_id"]}),
        "follow",
        None,
    )?;
    assert_eq!(queued["state"], "queued");
    let mid = field(&m, "matter_id")?;
    let page = db.work_feed("u", "reader", Some(mid), false)?;
    assert_eq!(page["items"][0]["run_id"], recipient.run["id"]);
    assert_eq!(page["items"][1]["status"], "queued");
    db.finish(&recipient, "completed", json!({"output":"result"}))?;
    db.tx(|c| {
        c.execute("DELETE FROM objects WHERE kind='direct_message'", [])?;
        c.execute(
            "DELETE FROM instance_settings WHERE name='native_direct_messages_v1'",
            [],
        )?;
        migrate_direct_messages(c)
    })?;
    let history = db.work_feed("u", "reader", Some(mid), false)?;
    assert_eq!(history["items"].as_array().unwrap().len(), 3);
    assert_eq!(history["items"][0]["run_id"], recipient.run["id"]);
    assert_eq!(history["items"][1]["content"], "result");
    assert_eq!(history["items"][2]["message_id"], queued["message_id"]);
    assert_eq!(history["items"][2]["quote"]["content"], "start");
    assert!(!history.to_string().contains("private coordination"));
    Ok(())
}

#[test]
fn migrate_only_legacy_visible_turns_once_without_replaying_work() -> Result<()> {
    let (db, outside) = setup("matter")?;
    db.finish(&outside, "completed", json!({"output":"unrelated session"}))?;
    db.post_work(
        "u",
        "reader",
        &json!({"content":"original"}),
        "request",
        None,
    )?;
    let w = db.claim("test", 120)?.unwrap();
    db.finish(&w, "completed", json!({"output":"old reply"}))?;
    db.tx(|c| {
        c.execute("DELETE FROM objects WHERE kind='direct_message'", [])?;
        c.execute(
            "DELETE FROM instance_settings WHERE name='native_direct_messages_v1'",
            [],
        )?;
        migrate_direct_messages(c)?;
        migrate_direct_messages(c)
    })?;
    let page = db.work_feed("u", "reader", None, false)?;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["items"][0]["content"], "original");
    assert_eq!(page["items"][1]["content"], "old reply");
    assert_eq!(page["unread"], 0);
    assert!(!page.to_string().contains("unrelated session"));
    assert!(db.claim("test", 120)?.is_none());
    Ok(())
}

#[test]
fn message_cursor_is_stable_across_equal_timestamps_and_new_sends() -> Result<()> {
    let (db, _) = setup("matter")?;
    db.tx(|c|{
        for i in 0..101 {
            direct::put(c,"u","reader",&json!({"agent_id":"reader","message_id":format!("m{i}"),"created_at":123,"role":"assistant","content":"ok"}))?;
        }
        Ok(())
    })?;
    let page = db.work_page("u", "reader", None, false, None)?;
    assert_eq!(page["has_more"], true);
    assert_eq!(page["items"][0]["message_id"], "m1");
    assert_eq!(page["items"][99]["message_id"], "m100");
    db.post_work("u", "reader", &json!({"content":"new"}), "new", None)?;
    let older = db.work_page("u", "reader", None, false, Some("m1"))?;
    assert_eq!(older["items"].as_array().unwrap().len(), 1);
    assert_eq!(older["items"][0]["message_id"], "m0");
    assert_eq!(older["has_more"], false);
    assert!(
        db.work_page("another", "reader", None, false, Some("m1"))
            .is_err()
    );
    Ok(())
}
