use super::*;

const ACTIONS: &[&str] = &[
    "inspect", "preview", "apply", "dispatch", "control", "track",
];

fn peers() -> Endpoint {
    let mut ep = endpoint("ois");
    ep.entries = ACTIONS
        .iter()
        .map(|name| {
            json!({
                "instance_ref":"admin-tools","action":name,
                "expected_source":{"channel":"ra-main","app":"remote-agent","action":name},
                "principal":"test-client","owner":"user","agents":["research","manager"],
                "fields":["description"],"caller_agents":["manager"],"caller_peer":"ra",
                "allow_created_agents":true
            })
        })
        .collect();
    ep
}

fn replica(home: &Path) -> App {
    let mut a = app(home);
    a.db = Store::open(home.join("state/loom.db"))
        .unwrap()
        .with_catalog(a.catalog.clone())
        .unwrap();
    a
}

fn initial(home: &Path) -> App {
    let a = replica(home);
    for id in ["manager", "research", "outside"] {
        a.catalog
            .create_agent("user", false, json!({"id":id,"name":id}))
            .unwrap();
    }
    a
}

fn command(a: &App, ep: &Endpoint, action: &str, args: Value, decision: &str) -> Envelope {
    let sender = Peer::new(&ep.realm, &ep.endpoint, &ep.peer, ep.key.as_bytes()).unwrap();
    let entry = ep.entries.iter().find(|i| i["action"] == action).unwrap();
    let payload = json!({"instance_ref":entry["instance_ref"],"action":action,"expected_source":entry["expected_source"],
        "principal":entry["principal"],"arguments":args,"decision_id":decision,
        "caller":{"agent_id":"manager","owner":"user","deployment":a.db.instance_id().unwrap()},"caller_peer":"ra"});
    sender
        .command(
            "oi.invoke",
            &id("request"),
            None,
            &(chrono::Utc::now() + chrono::Duration::seconds(90))
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            payload,
        )
        .unwrap()
}

async fn deliver(a: &App, ep: &Endpoint, packet: &Envelope) -> Value {
    receive(a, ep, packet).await;
    let reply =
        a.db.read(|c| {
            let found =
                a.db.journal
                    .lookup(
                        c,
                        &ep.realm,
                        &ep.endpoint,
                        &ep.peer,
                        "test-client",
                        packet.field("request_id"),
                    )
                    .unwrap()
                    .unwrap();
            Ok(found.1.unwrap())
        })
        .unwrap();
    reply["payload"].clone()
}
async fn call(a: &App, ep: &Endpoint, action: &str, args: Value) -> Value {
    let packet = command(a, ep, action, args, &id("decision"));
    let output = deliver(a, ep, &packet).await;
    assert!(output.get("error").is_none(), "{action} failed: {output}");
    output["result"].clone()
}

#[test]
fn all_publications_expose_actual_schemas_and_fixed_entry_has_no_recipient_override() {
    let mut ep = peers();
    let manifest = ep.manifest().unwrap().unwrap();
    let members = manifest["apps"][0]["actions"].as_array().unwrap();
    assert_eq!(members.len(), 6);
    for member in members {
        let schema = &member["input_schema"];
        assert_eq!(schema["additionalProperties"], false);
        assert!(jsonschema::validator_for(schema).is_ok());
        assert!(
            !schema["properties"]
                .as_object()
                .unwrap()
                .contains_key("caller")
        );
    }
    let index = ep
        .entries
        .iter()
        .position(|e| e["action"] == "dispatch")
        .unwrap();
    let mut fixed = ep.entries[index].clone();
    fixed["agent_id"] = "research".into();
    ep.entries.push(fixed.clone());
    assert!(ep.manifest().is_err());
    ep.entries = vec![fixed];
    let manifest = ep.manifest().unwrap().unwrap();
    let schema = &manifest["apps"][0]["actions"][0]["input_schema"];
    let validator = jsonschema::validator_for(schema).unwrap();
    assert!(validator.is_valid(&json!({"content":"hi"})));
    assert!(
        validator.is_valid(&json!({"content":"hi","occasion_key":["wechat","a1","group","g1"]}))
    );
    assert!(!validator.is_valid(&json!({"content":"hi","target":"other"})));
    assert!(!validator.is_valid(&json!({"content":"hi","agent_id":"other"})));
    assert!(!validator.is_valid(&json!({"content":"hi","session_id":"s"})));
    ep.entries[0]["expected_source"]["app"] = json!("unknown");
    assert!(ep.manifest().is_err());
}

#[test]
fn existing_dispatch_route_preserves_private_session_across_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("routes.db");
    let prior = json!([["realm","from","principal","inst","call_agent",
        {"channel":"ra", "app":"remote-agent", "action":"call_agent"},"receiver",
        ["peer",{"owner":"user","agent_id":"manager","deployment":"d"}]],["chat","group"]]);
    let mut current = prior.clone();
    current[0][4] = json!("dispatch");
    current[0][5]["action"] = json!("dispatch");
    let mut unrelated = prior.clone();
    unrelated[0][5]["app"] = json!("one-attention");
    Store::open(&path)
        .unwrap()
        .tx(|c| {
            c.execute(
                "DELETE FROM instance_settings WHERE name='dispatch-routes'",
                [],
            )?;
            for route in [&prior, &unrelated] {
                c.execute(
                    "INSERT INTO oi_occasions(owner,scope,sid) VALUES('user',?,'existing')",
                    [route.to_string()],
                )?;
            }
            Ok(())
        })
        .unwrap();
    for _ in 0..2 {
        Store::open(&path)
            .unwrap()
            .read(|c| {
                for route in [&current, &unrelated] {
                    let session: String = c.query_row(
                        "SELECT sid FROM oi_occasions WHERE owner='user' AND scope=?",
                        [route.to_string()],
                        |r| r.get(0),
                    )?;
                    assert_eq!(session, "existing");
                }
                let count: i64 =
                    c.query_row("SELECT count(*) FROM oi_occasions", [], |r| r.get(0))?;
                assert_eq!(count, 2);
                Ok(())
            })
            .unwrap();
    }
}

#[tokio::test]
async fn fixed_recipient_does_not_replace_caller_authorization() {
    let dir = tempfile::tempdir().unwrap();
    let a = initial(dir.path());
    let mut ep = peers();
    ep.entries.retain(|e| e["action"] == "dispatch");
    let config = ep.entries[0].as_object_mut().unwrap();
    config.insert("agent_id".into(), json!("research"));
    config.remove("caller_agents");
    config.remove("caller_peer");
    let packet = command(&a, &ep, "dispatch", json!({"content":"hi"}), "fixed");
    assert_eq!(
        deliver(&a, &ep, &packet).await["error"]["code"],
        "ENTRY_DENIED"
    );
}

#[tokio::test]
async fn session_revision_retries_and_runtime_controls_across_replicas() {
    let dir = tempfile::tempdir().unwrap();
    let a = initial(dir.path());
    let b = replica(dir.path());
    let ep = peers();
    let new = call(&a, &ep, "preview", json!({"resource":"session","target":"research","operation":"create", "desired":{"title":"check"}})).await;
    assert_eq!(new["changes"], json!({"title":"check"}));
    let packet = command(
        &a,
        &ep,
        "apply",
        json!({"plan_ref":new["plan_ref"]}),
        "first",
    );
    let out = deliver(&a, &ep, &packet).await;
    assert!(out["result"]["revision"].is_string(), "{out}");
    let session = &out["result"];
    assert!(session.get("selection").is_none());
    assert!(session.get("_selection_version").is_none());
    assert_eq!(out, deliver(&b, &ep, &packet).await);
    let duplicate = command(
        &a,
        &ep,
        "apply",
        json!({"plan_ref":new["plan_ref"]}),
        "first",
    );
    assert_eq!(session, &deliver(&b, &ep, &duplicate).await["result"]);
    let conflict = command(&a, &ep, "apply", json!({"plan_ref":"not-a-plan"}), "first");
    assert_eq!(
        deliver(&b, &ep, &conflict).await["error"]["code"],
        "CONFLICT"
    );
    let sid = &session["id"];
    let current = call(
        &b,
        &ep,
        "inspect",
        json!({"resource":"session","target":sid}),
    )
    .await;
    assert_eq!(current["revision"], session["revision"]);
    let rejected = command(
        &a,
        &ep,
        "preview",
        json!({"resource":"session","operation":"update","target":sid,"desired":{"title":"wrong","selection":[]}}),
        "no-session-scope",
    );
    assert_eq!(
        deliver(&a, &ep, &rejected).await["error"]["code"],
        "INVALID_ARGUMENT"
    );
    let patch = json!({"resource":"session","operation":"update","target":sid,"desired":{"title":"renamed"}});
    let stale = call(&b, &ep, "preview", patch.clone()).await;
    let current = call(&a, &ep, "preview", patch).await;
    let updated = call(&a, &ep, "apply", json!({"plan_ref":current["plan_ref"]})).await;
    assert_ne!(updated["revision"], current["revision"]);
    assert_eq!(updated["title"], "renamed");
    let stale = command(
        &b,
        &ep,
        "apply",
        json!({"plan_ref":stale["plan_ref"]}),
        "stale",
    );
    assert_eq!(deliver(&b, &ep, &stale).await["error"]["code"], "CONFLICT");
    let sessions = call(
        &a,
        &ep,
        "inspect",
        json!({"resource":"session","view":"list","target":"research"}),
    )
    .await;
    assert_eq!(sessions["items"][0]["revision"], updated["revision"]);

    let message = json!({"session_id":sid,"content":"investigate"});
    let submitted = call(&a, &ep, "dispatch", message).await;
    let rid = &submitted["run_id"];
    assert!(rid.is_string(), "{submitted}");
    let next = call(
        &b,
        &ep,
        "dispatch",
        json!({"session_id":sid,"content":"go on"}),
    )
    .await;
    assert_eq!(rid, &next["run_id"]);
    let runs = call(
        &a,
        &ep,
        "track",
        json!({"agent_id":"research","session_id":sid}),
    )
    .await;
    assert_eq!(runs["items"].as_array().unwrap().len(), 1);
    let stopped = call(
        &b,
        &ep,
        "control",
        json!({"operation":"stop","run_id":rid,"input":"stop now"}),
    )
    .await;
    assert_eq!(stopped["applied"], true);
    let stopped = call(&a, &ep, "track", json!({"run_id":rid})).await;
    assert_eq!(stopped["status"], "cancelled");
    assert!(stopped.get("agent_snapshot").is_none());
    let continued = call(
        &a,
        &ep,
        "control",
        json!({"operation":"continue","run_id":rid}),
    )
    .await;
    assert_eq!(continued["applied"], true);
    assert_ne!(&continued["run_id"], rid);
    let events = call(
        &b,
        &ep,
        "track",
        json!({"view":"events","agent_id":"research","session_id":sid,"limit":1}),
    )
    .await;
    assert_eq!(events["items"].as_array().unwrap().len(), 1);
    assert!(events["next_cursor"].is_string());
    let page = call(
        &a,
        &ep,
        "track",
        json!({"view":"events","session_id":sid,"cursor":events["next_cursor"]}),
    )
    .await;
    assert!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["type"] == "run.cancelled")
    );
}

#[tokio::test]
async fn actor_scope_and_implicit_vs_explicit_recipient() {
    check_actor_scope("session", 1).await;
    // Concurrent messages in a Matter Agent must each be independently
    // routable, even if the first reception is still processing a turn.
    check_actor_scope("matter", 2).await;
}
async fn check_actor_scope(mode: &str, count: usize) {
    let dir = tempfile::tempdir().unwrap();
    let a = replica(dir.path());
    for id in ["manager", "research", "outside"] {
        a.catalog
            .create_agent("user", false, json!({"id":id,"name":id,"work_mode":mode}))
            .unwrap();
    }
    let ep = peers();
    let outside =
        a.db.create_session("user", json!({"agent_id":"outside"}))
            .unwrap();
    for (action, body) in [
        (
            "inspect",
            json!({"resource":"session","target":outside["id"]}),
        ),
        (
            "dispatch",
            json!({"session_id":outside["id"],"content":"private"}),
        ),
        (
            "preview",
            json!({"resource":"session","operation":"create","target":"outside"}),
        ),
        (
            "preview",
            json!({"resource":"session","operation":"create","target":"research","desired":{"selection":[{"ref":"forged"}]}}),
        ),
        ("dispatch", json!({"target":"outside","content":"private"})),
        (
            "dispatch",
            json!({"target":"research","content":"private","session_id":"injected"}),
        ),
        (
            "preview",
            json!({"resource":"agent","operation":"delete","target":"manager"}),
        ),
        (
            "inspect",
            json!({"resource":"session","view":"list","target":"research","caller":{"agent_id":"manager"}}),
        ),
    ] {
        let packet = command(&a, &ep, action, body, &id("decision"));
        assert!(
            deliver(&a, &ep, &packet).await.get("error").is_some(),
            "{action}"
        );
    }
    for mut changed in [
        json!({"caller_peer":"other"}),
        json!({"caller_agents":["other"]}),
        json!({"caller_deployment":"wrong"}),
    ] {
        let mut bad = ep.clone();
        for entry in &mut bad.entries {
            entry
                .as_object_mut()
                .unwrap()
                .extend(changed.as_object_mut().unwrap().clone());
        }
        let packet = command(
            &a,
            &bad,
            "preview",
            json!({"resource":"session","operation":"create","target":"research"}),
            &id("decision"),
        );
        assert!(deliver(&a, &bad, &packet).await.get("error").is_some());
    }
    assert!(
        a.db.list("user", "run", None)
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    let args =
        json!({"target":"research","content":"check","occasion_key":["wechat","a1","group","g1"]});
    let packet = command(&a, &ep, "dispatch", args.clone(), "one");
    let first = deliver(&a, &ep, &packet).await;
    let packet = command(&a, &ep, "dispatch", args.clone(), "one");
    let again = deliver(&a, &ep, &packet).await;
    assert_eq!(first["result"], again["result"]);
    assert!(first["result"]["delivery_id"].is_string());
    assert!(first["result"].get("session_id").is_none());
    let run = call(
        &a,
        &ep,
        "track",
        json!({"operation_id": first["result"]["operation_id"]}),
    )
    .await;
    assert_eq!(run["agent_id"], "research");
    assert!(run["run_id"].is_string());
    let mut changed = args.clone();
    changed["target"] = "manager".into();
    let packet = command(&a, &ep, "dispatch", changed, "one");
    assert_eq!(deliver(&a, &ep, &packet).await["error"]["code"], "CONFLICT");
    call(&a, &ep, "dispatch", args).await;
    let sessions = call(
        &a,
        &ep,
        "inspect",
        json!({"resource":"session","view":"list","target":"research"}),
    )
    .await;
    assert_eq!(sessions["items"].as_array().unwrap().len(), count);
    assert_eq!(
        a.db.list("user", "run", None)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        count
    );
}

#[tokio::test]
async fn creation_grant_only_follows_original_service_and_actor() {
    let dir = tempfile::tempdir().unwrap();
    let a = initial(dir.path());
    let b = replica(dir.path());
    let ep = peers();
    let plan=call(&a,&ep,"preview",json!({"resource":"agent","operation":"create","desired":{"name":"New","description":"test"}})).await;
    assert_eq!(plan["status"], "ready");
    let body = json!({"plan_ref":plan["plan_ref"]});
    let one = command(&a, &ep, "apply", body.clone(), "create");
    let result = deliver(&a, &ep, &one).await;
    assert!(result["result"]["id"].is_string(), "{result}");
    let agent = &result["result"]["id"];
    let two = command(&b, &ep, "apply", body.clone(), "create");
    assert_eq!(result["result"], deliver(&b, &ep, &two).await["result"]);
    let again = call(&a, &ep, "apply", body).await;
    assert_eq!(again["id"], *agent);
    let tracked = call(
        &b,
        &ep,
        "track",
        json!({"operation_id":result["result"]["operation_id"]}),
    )
    .await;
    assert_eq!(tracked["id"], *agent);
    let detail = call(&b, &ep, "inspect", json!({"target":agent})).await;
    assert_eq!(detail["description"], "test");
    let patch = json!({"resource":"agent","operation":"update","target":agent,"desired":{"description":"changed"}});
    let stale = call(&a, &ep, "preview", patch.clone()).await;
    let ready = call(&b, &ep, "preview", patch).await;
    let receipt = call(&b, &ep, "apply", json!({"plan_ref":ready["plan_ref"]})).await;
    assert_ne!(receipt["revision"], detail["revision"]);
    let stale = command(
        &a,
        &ep,
        "apply",
        json!({"plan_ref":stale["plan_ref"]}),
        "stale",
    );
    assert_eq!(deliver(&a, &ep, &stale).await["error"]["code"], "CONFLICT");
    let mut unrelated = ep.clone();
    for entry in &mut unrelated.entries {
        entry["instance_ref"] = "other".into();
    }
    let unapproved = command(
        &a,
        &unrelated,
        "inspect",
        json!({"target":agent}),
        "forbidden",
    );
    assert_eq!(
        deliver(&a, &unrelated, &unapproved).await["error"]["code"],
        "ENTRY_DENIED"
    );
    let self_update = command(
        &a,
        &ep,
        "preview",
        json!({"resource":"agent","operation":"update","target":"manager","desired":{"description":"changed"}}),
        "denied",
    );
    assert_eq!(
        deliver(&a, &ep, &self_update).await["error"]["code"],
        "ENTRY_DENIED"
    );
    let planned = call(
        &b,
        &ep,
        "preview",
        json!({"resource":"agent","operation":"delete","target":agent}),
    )
    .await;
    let deleted = call(&a, &ep, "apply", json!({"plan_ref":planned["plan_ref"]})).await;
    assert_eq!(deleted["deleted"], true);
    let query = command(&a, &ep, "inspect", json!({"target":agent}), "gone");
    assert_eq!(
        deliver(&a, &ep, &query).await["error"]["code"],
        "ENTRY_DENIED"
    );
}

#[tokio::test]
async fn narrower_scopes_do_not_expand_when_verbs_are_grouped() {
    let dir = tempfile::tempdir().unwrap();
    let a = initial(dir.path());
    let mut ep = peers();
    for entry in &mut ep.entries {
        entry["operations"] = json!(["agent.read", "agent.update", "session.create"]);
        entry["preview_only"] = json!(["agent.update"]);
    }
    let before = call(&a, &ep, "inspect", json!({"target":"research"})).await;
    let list = command(&a, &ep, "inspect", json!({}), "list");
    assert_eq!(
        deliver(&a, &ep, &list).await["error"]["code"],
        "ENTRY_DENIED"
    );
    let preview = call(&a,&ep,"preview",json!({"resource":"agent","operation":"update","target":"research","desired":{"description":"preview"}})).await;
    let body = json!({"plan_ref":preview["plan_ref"]});
    let denied = command(&a, &ep, "apply", body.clone(), "apply");
    assert_eq!(
        deliver(&a, &ep, &denied).await["error"]["code"],
        "ENTRY_DENIED"
    );
    // Even if changed by the publisher, a plan cannot be moved across policies.
    for entry in &mut ep.entries {
        entry["preview_only"] = json!([]);
    }
    let changed = command(&a, &ep, "apply", body, "again");
    assert_eq!(
        deliver(&a, &ep, &changed).await["error"]["code"],
        "CONFLICT"
    );
    assert_eq!(
        call(&a, &ep, "inspect", json!({"target":"research"})).await,
        before
    );
}

#[tokio::test]
async fn refresh_jobs_are_scoped_and_durable() {
    let dir = tempfile::tempdir().unwrap();
    let a = initial(dir.path());
    let mut ep = peers();
    for entry in &mut ep.entries {
        entry["plugins"] = json!(["office"]);
    }
    a.catalog
        .manage(
            "user",
            true,
            "POST",
            "plugins",
            json!({"id":"office","enabled":true,"package":"internal-tools","version":crate::catalog::OI_VERSION}),
        )
        .await
        .unwrap();
    let submitted = command(
        &a,
        &ep,
        "control",
        json!({"operation":"refresh_catalog"}),
        "refresh",
    );
    let result = deliver(&a, &ep, &submitted).await;
    assert_eq!(result["result"]["instances"], json!(["office"]), "{result}");
    let read_token = |a: &App| {
        a.db.read(|c| {
            Ok(c.query_row(
                "SELECT token FROM oi_refresh_tasks WHERE instance='office'",
                [],
                |r| r.get::<_, String>(0),
            )?)
        })
        .unwrap()
    };
    let initial = read_token(&a);
    let tracked = call(&a, &ep, "track", json!({"operation_id":initial})).await;
    assert_eq!(tracked["status"], "pending");
    assert_eq!(tracked["results"]["office"], "pending");
    let b = replica(dir.path());
    let duplicate = command(
        &b,
        &ep,
        "control",
        json!({"operation":"refresh_catalog"}),
        "refresh",
    );
    deliver(&b, &ep, &duplicate).await;
    assert_eq!(initial, read_token(&b));
    let denied = command(
        &a,
        &ep,
        "control",
        json!({"operation":"refresh_catalog","target":"outside"}),
        "denied",
    );
    assert_eq!(
        deliver(&a, &ep, &denied).await["error"]["code"],
        "ENTRY_DENIED"
    );
    assert_eq!(initial, read_token(&b));
}

#[test]
fn outbound_identity_is_bound_to_run_only_for_management_sdk() {
    let store = Store::open(":memory:").unwrap();
    let (_, _, w) = setup(&store);
    let ep = peers();
    let command = |app: &str, route: Value| {
        let call=store.record_call(&w,"tool_call",json!({"call_key":id("key"),"tool_id":"tools.inspect","arguments":{"caller":"fake"}})).unwrap();
        let cid = field(&call, "id").unwrap();
        let data = json!({"instance_ref":"admin-tools","action":"inspect","expected_source":{"channel":"ra-main","app":app,"action":"inspect"},"arguments":{"caller":"fake"}});
        store
            .submit_native(&w, cid, &ep, json!({"binding":{"routing_key":route}}), data)
            .unwrap();
        store
            .read(|c| Ok(ep.existing(c, &store.journal, cid).unwrap().unwrap().0))
            .unwrap()
    };
    let sent = command("remote-agent", Value::Null);
    assert_eq!(
        sent["payload"]["caller"],
        json!({"owner":"u","agent_id":"reader","deployment":store.instance_id().unwrap()})
    );
    assert_eq!(sent["payload"]["arguments"]["caller"], "fake");
    assert!(
        command("ordinary", Value::Null)["payload"]
            .get("caller")
            .is_none()
    );
    assert!(
        command("remote-agent", json!("host"))["payload"]
            .get("caller")
            .is_none()
    );
}

#[tokio::test]
async fn missing_agent_identity_requires_an_explicit_service_principal() {
    let dir = tempfile::tempdir().unwrap();
    let a = initial(dir.path());
    let ep = peers();
    let no_agent = || {
        let packet = command(
            &a,
            &ep,
            "inspect",
            json!({"target":"research"}),
            &id("nonce"),
        );
        let mut raw = (*packet).clone();
        let p = raw["payload"].as_object_mut().unwrap();
        p.remove("caller");
        p.remove("caller_peer");
        Envelope::new(raw).unwrap()
    };
    let packet = no_agent();
    assert_eq!(
        deliver(&a, &ep, &packet).await["error"]["code"],
        "ENTRY_DENIED"
    );
    let mut script = ep.clone();
    for entry in &mut script.entries {
        let settings = entry.as_object_mut().unwrap();
        settings.remove("caller_peer");
        settings.remove("caller_agents");
        settings.insert("service_principal".into(), true.into());
    }
    let allowed = no_agent();
    let response = deliver(&a, &script, &allowed).await;
    assert_eq!(response["result"]["id"], "research", "{response}");
    let as_agent = command(
        &a,
        &script,
        "inspect",
        json!({"target":"research"}),
        "opaque",
    );
    assert_eq!(
        deliver(&a, &script, &as_agent).await["error"]["code"],
        "ENTRY_DENIED"
    );
}
