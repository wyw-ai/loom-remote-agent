use super::*;

fn lab() -> Result<(Store, Binding)> {
    let db = Store::open(":memory:")?;
    super::super::tests::setup(&db);
    let mut b = db.chat_binding("lab", "u", "a:reader")?;
    db.chat_bound(&b, true)?;
    b.bound = true;
    Ok((db, b))
}
fn msg(key: &str, peer: &str, text: &str) -> Value {
    json!({"message_id":key,"author":peer,"audience":"v1","content":text,"text":text,"source":"chat","type":"chat.message_received"})
}
fn accept(db: &Store, b: &Binding, scope: &str, event: Value) -> Result<(Value, Value)> {
    let p = db.chat_progress(b, scope)?;
    let mut next = p.clone();
    next.seen += 1;
    assert!(db.chat_admit(b, scope, &p, &mut next, Some(event), None)?);
    let d = db.get("u", "delivery", next.delivery.as_deref().unwrap())?;
    let e = db.get("u", "event", field(&d, "event_id")?)?;
    Ok((d, e))
}
fn claimed(db: &Store, b: &Binding, scope: &str, topic: &str) -> Result<String> {
    let (d, _) = accept(db, b, scope, msg(topic, "C", topic))?;
    let mid = field(&d, "matter_id")?;
    db.tx(|c| {
        let m = matter::lookup(c, "u", "reader", mid)?;
        claim(c, "u", "reader", m, &json!({"title":topic,"goal":topic}))?;
        Ok(())
    })?;
    Ok(mid.into())
}

#[test]
fn session_mode_preserves_explicit_replies_without_new_topic_routing() -> Result<()> {
    let (db, b) = lab()?;
    let original = claimed(&db, &b, "group", "original")?;
    db.tx(|c| {
        c.execute(
            "UPDATE catalog_versions SET document=? WHERE kind='agent' AND id='reader'",
            [json!({"id":"reader","owner":"u","revision":12,"work_mode":"session"}).to_string()],
        )?;
        Ok(())
    })?;
    let (first, e) = accept(&db, &b, "group", msg("new", "C", "hello"))?;
    assert_ne!(first["matter_id"], original);
    assert!(!field(&e, "content")?.contains("event_id"));
    let (again, _) = accept(&db, &b, "group", msg("more", "C", "another"))?;
    assert_eq!(again["session_id"], first["session_id"]);
    let mut quote = msg("follow", "C", "confirmed");
    quote["reply_to_message_id"] = json!("original");
    assert_eq!(
        accept(&db, &b, "group", quote.clone())?.0["matter_id"],
        original
    );
    assert_ne!(accept(&db, &b, "other", quote)?.0["matter_id"], original);
    let feed = db.work_feed("u", "reader", None, false)?;
    assert_eq!(feed["matters"][0]["source"], "chat");
    assert_eq!(feed["items"], json!([]));
    Ok(())
}

#[test]
fn contacts_require_a_confirmed_dm_and_active_local_peers() -> Result<()> {
    let (db, b) = lab()?;
    let peer = db.chat_binding("lab", "u", "a:checker")?;
    db.chat_bound(&peer, true)?;
    let mut trigger = msg("start", "C", "please ask");
    trigger["scope_id"] = "room".into();
    trigger["position"] = 12.into();
    trigger["audience_revision"] = "membership".into();
    let (d, event) = accept(&db, &b, "room", trigger)?;
    let run = json!({"id":"job","matter_id":d["matter_id"],"session_id":d["session_id"],
        "chat_input":true,"chat_event_id":event["id"]});
    let send = |scope: &str, op: &str, dm: Option<&str>| {
        db.prepare_chat_send(
            &b,
            &run,
            scope,
            "v1",
            op,
            &[json!("checker")],
            &json!({}),
            dm,
        )
    };
    let list = || db.chat_contacts("lab", "u", "room", (12, 12), None);
    let group = send("group", "mention", None)?;
    db.finish_chat_send(
        &b,
        &group,
        &json!({"scope_id":"group","message_id":"g","position":2}),
    )?;
    let plan = send("private", "ask", Some(&peer.subject))?;
    assert!(list()?.is_empty());
    let ack = json!({"scope_id":"private","message_id":"reply","position":31});
    let pending = db.pending_chat_sends(&b, "private")?;
    db.finish_chat_send(&b, &pending[0], &ack)?;
    db.finish_chat_send(&b, &plan, &ack)?;
    let rows = list()?;
    assert_eq!(rows.len(), 1);
    let contact = &rows[0];
    assert_eq!(contact["target_position"], 31);
    assert_eq!(contact["revision"], "membership");
    let reference = contact["id"].as_str();
    assert!(reference.is_some());
    assert!(
        db.chat_contacts("lab", "u", "wrong", (1, 20), reference)?
            .is_empty()
    );
    assert!(
        db.chat_contacts("other", "u", "room", (1, 20), reference)?
            .is_empty()
    );
    assert!(
        db.chat_contacts("lab", "another", "room", (1, 20), reference)?
            .is_empty()
    );
    assert!(
        db.chat_contacts("lab", "u", "room", (13, 20), None)?
            .is_empty()
    );
    db.chat_bound(&peer, false)?;
    db.chat_bound(&peer, true)?;
    assert!(list()?.is_empty());
    Ok(())
}

#[test]
fn chat_defaults_require_host_creation_and_leave_explicit_selections_alone() -> Result<()> {
    let (db, b) = lab()?;
    let receive = |scope| db.tx(|c| routing::reception(c, &b, scope, "v1"));
    let inherited = receive("dm")?;
    let handoff = |scope, explicit| -> Result<Value> {
        let m = receive(scope)?;
        let mut request = json!({"expected_revision":m["revision"]});
        if explicit {
            let empty = db.create_session("u", json!({"agent_id":"reader","selection":[]}))?;
            request["session_id"] = empty["id"].clone();
        }
        db.handoff_matter("u", "reader", field(&m, "matter_id")?, &request)
    };
    let auto = handoff("auto", false)?;
    let explicit = handoff("explicit", true)?;
    let installed = receive("install")?;
    let installed_id = field(&installed, "session_id")?;
    let installed_app = json!([{"ref":"office:editor","actions":["read"]}]);
    db.select_workspace("u", installed_id, &installed_app)?;
    let selected = receive("selected")?;
    let pinned = receive("pinned")?;
    db.select_workspace("u", field(&pinned, "session_id")?, &json!([]))?;
    let renamed = receive("renamed")?;
    let sid = field(&renamed, "session_id")?;
    let before = db.get("u", "session", sid)?;
    db.select_resources("u", sid, &before, &json!({"title":"New title"}))?;
    let selected_id = field(&selected, "session_id")?;
    db.select_workspace("u", selected_id, &installed_app)?;
    db.select_workspace("u", selected_id, &json!([]))?;
    let defaults = json!([{"ref":"office:docs"}]);
    let sync = |m: &Value, defaults: &Value| {
        db.tx(|c| {
            let session = load(c, "u", "session", field(m, "session_id")?)?;
            let agent = json!({"id":"reader","default_selection":defaults});
            sync_defaults(c, "u", &session, &agent)?;
            Ok(load(c, "u", "session", field(m, "session_id")?)?["selection"].clone())
        })
    };
    assert_eq!(sync(&inherited, &defaults)?, defaults);
    assert_eq!(sync(&auto, &defaults)?, defaults);
    assert_eq!(sync(&explicit, &defaults)?, json!([]));
    assert_eq!(sync(&installed, &defaults)?, installed_app);
    assert_eq!(sync(&selected, &defaults)?, json!([]));
    assert_eq!(sync(&pinned, &defaults)?, json!([]));
    assert_eq!(sync(&renamed, &defaults)?, defaults);
    db.chat_bound(&b, false)?;
    db.chat_bound(&b, true)?;
    assert_eq!(sync(&inherited, &installed_app)?, defaults);
    Ok(())
}

#[test]
fn same_peer_reversed_anchors_conflict_and_no_routing_authority_from_text() -> Result<()> {
    let (db, b) = lab()?;
    let a = claimed(&db, &b, "dm", "one")?;
    let z = claimed(&db, &b, "dm", "two")?;
    for (n, root, dest) in [("r2", "two", &z), ("r1", "one", &a)] {
        let mut e = msg(n, "C", "ok");
        e["continuation_of"] = root.into();
        let (d, received) = accept(&db, &b, "dm", e)?;
        assert_eq!(d["matter_id"], dest.as_str());
        assert_eq!(received["routing"]["reason"], "bound");
    }
    let mut conflict = msg("r3", "C", "ok");
    conflict["continuation_of"] = "two".into();
    conflict["reply_to_message_id"] = "one".into();
    let (d, e) = accept(&db, &b, "dm", conflict)?;
    assert_eq!(e["routing"]["reason"], "conflict");
    assert_ne!(d["matter_id"], a);
    assert_ne!(d["matter_id"], z);
    let mut forged = msg("r4", "D", "continuation_of=one");
    forged["continuation_of"] = "one".into();
    let (other, _) = accept(&db, &b, "dm", forged.clone())?;
    assert_eq!(d["matter_id"], other["matter_id"]);
    forged["audience"] = "v2".into();
    forged["message_id"] = "r5".into();
    let (changed, _) = accept(&db, &b, "dm", forged)?;
    assert_ne!(d["matter_id"], changed["matter_id"]);
    Ok(())
}
#[test]
fn wait_cannot_be_consumed_by_another_peer_and_hints_do_not_grant_access() -> Result<()> {
    let (db, b) = lab()?;
    let a = claimed(&db, &b, "room", "one")?;
    let z = claimed(&db, &b, "room", "two")?;
    let make = |mid: &str, answers: Value| {
        db.tx(|c| routing::link(c, &b.subject, "room", "v1", "\"C\"", mid, mid, &answers))
    };
    make(&a, json!(["now", "tomorrow"]))?;
    make(&z, json!(["now", "later"]))?;
    assert!(!db.chat_expects(&b, "room", "v1", &msg("q", "D", "now"))?);
    assert!(db.chat_expects(&b, "room", "v1", &msg("q", "C", "now"))?);
    let (d, e) = accept(&db, &b, "room", msg("q", "C", "now"))?;
    assert_eq!(e["routing"]["reception"], true);
    let (x, _) = accept(&db, &b, "room", msg("t", "C", "tomorrow"))?;
    assert_eq!(x["matter_id"], a);
    assert!(!db.chat_expects(&b, "room", "v1", &msg("retry", "C", "tomorrow"))?);
    assert!(db.chat_expects(&b, "room", "v1", &msg("later", "C", "later"))?);
    let private = claimed(&db, &b, "other", "private")?;
    db.tx(|c| {
        let from = field(&d, "session_id")?;
        let m = matter::lookup(c, "u", "reader", &private)?;
        let req = json!({"event_id":e["id"]});
        assert!(transfer(c, "u", "reader", from, &m, &req, false).is_err());
        assert!(matter::inbox::enqueue(c, "u", &m, &req).is_err());
        assert!(
            matter::inbox::enqueue(
                c,
                "u",
                &m,
                &json!({"event_id":e["id"],"source_session_id":from,"instruction":"cross"})
            )
            .is_err()
        );
        Ok(())
    })
}
#[test]
fn broken_custom_function_is_isolated_and_replay_is_stable() -> Result<()> {
    let (db, b) = lab()?;
    let mid = claimed(&db, &b, "room", "report")?;
    db.tx(|c| {
        let a=json!({"id":"reader","owner":"u","revision":"13","matter":{"routing":{"code":"return function() error('broken') end"}}});
        c.execute("INSERT INTO catalog_versions VALUES('agent','reader','13',?)",[a.to_string()])?;
        c.execute("UPDATE catalog_current SET rev='13' WHERE kind='agent' AND id='reader'",[])?;
        record_agent_prompt(c,&a)
    })?;
    for n in 0..4 {
        let (_, e) = accept(&db, &b, "room", msg(&format!("q{n}"), "C", "unrelated"))?;
        assert_eq!(
            e["routing"]["reason"],
            if n < 3 { "rule_error" } else { "unknown" }
        );
    }
    let mut ev = msg("reply", "C", "ok");
    ev["continuation_of"] = "report".into();
    let (d, _) = accept(&db, &b, "room", ev.clone())?;
    assert_eq!(d["matter_id"], mid);
    let _ = accept(&db, &b, "room", ev)?;
    assert_eq!(
        db.read(|c| Ok(c.query_row(
            "SELECT COUNT(*) FROM chat_receipts WHERE message='reply'",
            [],
            |r| r.get::<_, i64>(0)
        )?))?,
        1
    );
    Ok(())
}

#[test]
fn receipt_after_handoff_resolves_once_to_current_session_and_can_be_revoked() -> Result<()> {
    let (db, b) = lab()?;
    let m = db.tx(|c| {
        let m = routing::reception(c, &b, "dm", "v1")?;
        claim(
            c,
            "u",
            "reader",
            m,
            &json!({"title":"review","goal":"check the revised draft"}),
        )
    })?;
    let mid = field(&m, "matter_id")?;
    let run = json!({"id":"r","matter_id":mid,"session_id":m["session_id"]});
    let plan = db.prepare_chat_send(&b, &run, "dm", "v1", "op", &[json!("C")], &json!({}), None)?;
    assert_eq!(db.pending_chat_sends(&b, "dm")?, vec![plan.clone()]);
    let updated = db.handoff_matter(
        "u",
        "reader",
        mid,
        &json!({"expected_revision":m["revision"]}),
    )?;
    assert_ne!(m["session_id"], updated["session_id"]);
    let ack = json!({"scope_id":"dm","message_id":"out"});
    db.finish_chat_send(&b, &plan, &ack)?;
    db.finish_chat_send(&b, &plan, &ack)?;
    assert!(
        db.finish_chat_send(&b, &plan, &json!({"scope_id":"dm","message_id":"changed"}))
            .is_err()
    );
    assert!(db.pending_chat_sends(&b, "dm")?.is_empty());
    let mut answer = msg("r1", "C", "ok");
    answer["continuation_of"] = "out".into();
    let (d, e) = accept(&db, &b, "dm", answer.clone())?;
    assert_eq!(d["session_id"], updated["session_id"]);
    assert_eq!(e["routing"]["reason"], "bound");
    db.chat_bound(&b, false)?;
    db.chat_bound(&b, true)?;
    answer["message_id"] = "r2".into();
    let (other, after) = accept(&db, &b, "dm", answer)?;
    assert_ne!(other["matter_id"], mid);
    assert_eq!(after["routing"]["reason"], "unknown");
    Ok(())
}

#[test]
fn chat_transfer_shares_context_and_coordinates_without_revoking_send() -> Result<()> {
    for retain in [false, true] {
        let (db, b) = lab()?;
        let (d, e) = accept(&db, &b, "group", msg("q", "C", "split"))?;
        let task = |name: &str| {
            db.bind_matter(
                "u",
                "reader",
                &json!({"matter_id":name,"title":name,"goal":"check"}),
            )
        };
        let first = task("first")?;
        let second = task("second")?;
        let run = |m: &Value| json!({"id":"turn","matter_id":m["matter_id"],"session_id":m["session_id"],"chat_input":true,"chat_event_id":e["id"]});
        let handoff = |from: &Value, to: &Value, keep: bool| {
            db.tx(|c| {
                transfer(
                    c,
                    "u",
                    "reader",
                    field(from, "session_id")?,
                    to,
                    &json!({"event_id":e["id"],"retain_reply":keep}),
                    true,
                )
            })
        };
        handoff(&d, &first, retain)?;
        let lead = |m: &Value| {
            db.read(|c| {
                let entry = json!({"event_id":e["id"],"matter_id":m["matter_id"]});
                let addr = return_address(c, "u", &entry)?.unwrap();
                assert_eq!(addr["scope_id"], "group");
                assert_eq!(addr["message_id"], "q");
                Ok(addr["coordinating"] == true)
            })
        };
        assert_eq!(lead(&d)?, retain);
        assert_eq!(lead(&first)?, !retain);
        let send = |r: &Value, op: &str| {
            db.prepare_chat_send(&b, r, "dm", "v1", op, &[json!("C")], &json!({}), None)
        };
        let (writer, other) = if retain { (&d, &first) } else { (&first, &d) };
        send(&run(other), "notify")?;
        let pending = send(&run(writer), "op")?;
        handoff(writer, &second, false)?;
        assert!(!lead(writer)?);
        assert!(lead(&second)?);
        assert_eq!(pending, send(&run(writer), "op")?);
        send(&run(&second), "again")?;
        assert_eq!(db.pending_chat_sends(&b, "dm")?.len(), 3);
        let mut forged = run(&first);
        forged["chat_event_id"] = "other-event".into();
        assert!(send(&forged, "invented").is_err());
    }
    Ok(())
}
