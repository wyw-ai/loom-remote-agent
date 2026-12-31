use super::*;

#[test]
fn allow_follows_one_tool_across_sessions_while_deny_and_ban_differ() -> Result<()> {
    let db = Store::open(":memory:")?;
    let (_, _, mut w) = tests::setup(&db);
    let q = json!({"ref":"books","members":["read"],"name":"library","reason":"read a note"});
    let request = db.request_tool(&w.run, &q)?;
    assert_eq!(request["status"], "ask");
    assert_eq!(request["pending"], true);
    assert_eq!(request, db.request_tool(&w.run, &q)?);
    let key = field(&request, "id")?;
    let update = |op: &str| {
        db.tx(|c| {
            let r = load(c, "u", KIND, key)?;
            change(c, "u", "reader", r, op, "administrator")
        })
    };
    let denied = update("deny")?;
    assert_eq!(denied["status"], "ask");
    assert_eq!(denied["pending"], false);
    let second = db.request_tool(&w.run, &q)?;
    assert_ne!(request["request_id"], second["request_id"]);
    db.approve_inline(&w.run, &q)?;
    w.run["session_id"] = "other".into();
    w.run["id"] = "next".into();
    assert_eq!(db.request_tool(&w.run, &q)?["status"], "allow");
    db.read(|c| {
        assert_eq!(
            tool_state(c, "u", "reader", "books", "read", "ask")?,
            "allow"
        );
        for (owner, agent, key, member) in [
            ("u", "reader", "books", "write"),
            ("u", "other", "books", "read"),
            ("u", "reader", "drive", "read"),
            ("other", "reader", "books", "read"),
        ] {
            assert_eq!(tool_state(c, owner, agent, key, member, "ask")?, "ask");
        }
        Ok(())
    })?;
    assert_eq!(update("ban")?["status"], "ban");
    assert_eq!(db.request_tool(&w.run, &q)?["pending"], false);
    assert!(db.approve_inline(&w.run, &q).is_err());
    assert_eq!(
        db.read(|c| tool_state(c, "u", "reader", "books", "read", "allow"))?,
        "ban"
    );
    assert_eq!(update("ask")?["status"], "ask");
    assert_eq!(
        db.read(|c| tool_state(c, "u", "reader", "books", "read", "allow"))?,
        "ask"
    );
    assert_eq!(db.request_tool(&w.run, &q)?["pending"], true);
    Ok(())
}
#[test]
fn a_model_cannot_approve_its_own_request_or_supply_a_legacy_scope() -> Result<()> {
    let db = Store::open(":memory:")?;
    let (_, _, w) = tests::setup(&db);
    let q = json!({"ref":"app","members":["read"],"name":"app","reason":"task"});
    let v = db.request_tool(&w.run, &q)?;
    let reply = json!({"request_id":v["request_id"],"operation":"allow"});
    assert!(db.channel_decision(&w.run, &reply, "x").is_err());
    let def = management_schema("access", false).unwrap();
    let validator = jsonschema::validator_for(&def).unwrap();
    assert!(validator.is_valid(&reply));
    for k in [
        "evidence",
        "scope",
        "duration_seconds",
        "resource",
        "new_file",
        "sender",
        "approved",
    ] {
        let mut attempt = json!({"ref":"app","actions":["read"]});
        attempt[k] = "x".into();
        assert!(!validator.is_valid(&attempt));
    }
    Ok(())
}

#[test]
fn plain_text_requests_are_unambiguous_and_bound_to_their_speaker() -> Result<()> {
    let db = Store::open(":memory:")?;
    let _ = tests::setup(&db);
    let ask = |speaker: &str, tool: &str| {
        let review = json!({"ref":"app","members":[tool],"reason":"personal note"});
        let source = json!({"session_id":"s","source":"chat","conversation":"c","sender":speaker});
        db.tx(|c| request_tool(c, "u", "reader", &review, &source))
    };
    let first = ask("alice", "read")?;
    assert!(first["request_id"].is_string());
    assert_eq!(ask("alice", "read")?, first);
    assert!(ask("alice", "write").is_err());
    let elsewhere = ask("bob", "read")?;
    assert_eq!(elsewhere["pending"], true);
    assert!(elsewhere["reason"].is_null() && elsewhere["request_id"].is_null());
    assert!(ask("bob", "write")?["request_id"].is_string());
    Ok(())
}
