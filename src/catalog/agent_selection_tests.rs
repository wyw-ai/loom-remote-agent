use super::*;

#[tokio::test]
async fn context_selector_requires_a_registered_hook_on_save_and_execution() {
    let home = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(home.path()).unwrap();
    let selection = json!({"context_plugin":"compaction","grants":{"plugins":["compaction"]}});
    let mut spec = json!({"id":"worker"});
    merge(&mut spec, &selection);
    let reject = |error: String| {
        assert!(
            error.starts_with("invalid:")
                && error.contains("compaction")
                && error.contains("loom.context"),
            "{error}"
        );
    };
    reject(catalog.create_agent("qa", true, spec).unwrap_err());
    let original = catalog
        .create_agent("qa", true, json!({"id":"worker"}))
        .unwrap();
    assert!(original["context_plugin"].is_null());
    reject(
        catalog
            .patch_agent("qa", true, "worker", selection.clone())
            .unwrap_err(),
    );
    assert_eq!(catalog.get_agent("qa", false, "worker").unwrap(), original);

    // A package revision can change after an otherwise valid Agent binding.
    let old = catalog.get("plugin", "compaction").unwrap();
    let source =
        "return function(loom) loom.register_context(function() return {'selected'} end) end";
    catalog
        .manage(
            "qa",
            true,
            "POST",
            "/api/plugins/compaction/versions",
            json!({"version":"2.0.0","code":source}),
        )
        .await
        .unwrap();
    catalog
        .manage(
            "qa",
            true,
            "PATCH",
            "/api/plugins/compaction",
            json!({"version":"2.0.0"}),
        )
        .await
        .unwrap();
    catalog
        .patch_agent("qa", true, "worker", selection)
        .unwrap();
    let invoke = || catalog.apply_hook("qa", "worker", "context", &json!({}));
    assert_eq!(invoke().unwrap(), Some(json!(["selected"])));
    catalog
        .manage(
            "qa",
            true,
            "PATCH",
            "/api/plugins/compaction",
            json!({"version":old["version"]}),
        )
        .await
        .unwrap();
    reject(invoke().unwrap_err());
}

fn oi_fixture() -> (tempfile::TempDir, Catalog) {
    let home = tempfile::tempdir().unwrap();
    let c = Catalog::open(home.path()).unwrap();
    c.save(
        "plugin",
        "office",
        json!({"id":"office","enabled":true,"package":"internal-tools","version":crate::catalog::OI_VERSION}),
        None,
        None,
    )
    .unwrap();
    let settings = c
        .save(
            "settings",
            "office",
            json!({"transport":"oi-http","ois_instance_id":"ois_1","workspace_owner":"qa"}),
            None,
            None,
        )
        .unwrap();
    for service in ["docs", "browser", "manage"] {
        let set = format!("office.{service}");
        let mut members = vec![];
        for action in ["read", "write"] {
            let key = format!("{set}.{action}");
            let tool = json!({"source":"oi","id":key,"toolset":set,"instance":"office","settings_revision":settings["revision"],
                "binding":{"instance_ref":service,"member":action,"source":{"action":action,"app":service,"channel":"desk"},"manager":service=="manage"}});
            c.save("tool", &key, tool, None, None).unwrap();
            members.push(key);
        }
        c.save("toolset",&set,json!({"source":"oi","id":set,"instance":"office","ready":true,"members":members,"settings_revision":settings["revision"]}),None,None).unwrap();
    }
    (home, c)
}

#[test]
fn initial_apps_pin_one_account_and_leave_explicit_and_existing_agents_alone() {
    let (_home, mut c) = oi_fixture();
    let old = c.create_agent("qa", false, json!({"id":"old"})).unwrap();
    let configure = |c: &mut Catalog, owner: &str, ois: &str, app: &str, action: &str| {
        c.first_use = Arc::new(serde_json::from_value(json!({owner:{
            "initial_apps":[{"ois_instance_id":ois,"instance_ref":app,"app":app,"channel":"desk","actions":[action]}]
        }})).unwrap());
    };
    configure(&mut c, "qa", "ois_1", "docs", "read");
    let fresh = c
        .create_agent("qa", false, json!({"id":"fresh","name":"New"}))
        .unwrap();
    assert_eq!(fresh["default_selection"], fresh["allowed_selection"]);
    assert_eq!(array(&fresh["allowed_selection"]).count(), 1);
    assert_eq!(fresh["allowed_selection"][0]["actions"], json!(["read"]));
    let rows = c.capabilities_for("qa", false, "fresh", false).unwrap();
    assert_eq!(rows[0]["app"], "docs");
    assert_eq!(array(&rows[0]["actions"]).count(), 1);
    assert_eq!(c.get_agent("qa", false, "old").unwrap(), old);
    let explicit = c
        .create_agent("qa", true, json!({"id":"empty","allowed_selection":[]}))
        .unwrap();
    assert_eq!(explicit["allowed_selection"], json!([]));
    let other = c
        .create_agent("bob", false, json!({"id":"different"}))
        .unwrap();
    assert!(!other["default_selection"].is_array());
    for (owner, ois, app, action) in [
        ("qa", "ois_2", "docs", "read"),
        ("qa", "ois_1", "docs", "removed"),
        ("qa", "ois_1", "manage", "read"),
        ("bob", "ois_1", "docs", "read"),
    ] {
        configure(&mut c, owner, ois, app, action);
        let error = c
            .create_agent(owner, false, json!({"id":"unbound"}))
            .unwrap_err();
        assert!(error.starts_with("conflict: initial OI"), "{error}");
        assert!(c.get_agent(owner, false, "unbound").is_err());
    }
}

#[test]
fn chat_uses_current_defaults_at_admission_without_rewriting_work_or_active_runs()
-> crate::store::Result<()> {
    let (home, c) = oi_fixture();
    let db =
        crate::store::Store::open(home.path().join("state/loom.db"))?.with_catalog(c.clone())?;
    c.create_agent("qa", true, json!({"id":"worker"})).unwrap();
    let rows = c.capabilities_for("qa", true, "worker", true).unwrap();
    let docs = array(&rows).find(|r| r["app"] == "docs").unwrap()["ref"].clone();
    let read = json!([{"ref":docs,"actions":["read"]}]);
    let set = |selection: &Value| {
        c.patch_agent(
            "qa",
            true,
            "worker",
            json!({"allowed_selection":selection,"default_selection":selection}),
        )
        .unwrap();
    };
    let binding = db.chat_binding("lab", "qa", "a:worker")?;
    db.chat_bound(&binding, true)?;
    let send = |key: &str| -> crate::store::Result<()> {
        let p = db.chat_progress(&binding, "group")?;
        let mut next = p.clone();
        next.seen += 1;
        let message = json!({"message_id":key,"author":"C","audience":"v1","content":"hello","source":"chat","type":"chat.message_received"});
        assert!(db.chat_admit(&binding, "group", &p, &mut next, Some(message), None)?);
        Ok(())
    };
    let work = db.create_session("qa", json!({"agent_id":"worker","selection":[]}))?;
    send("first")?;
    let first = db.claim("reader", 120)?.unwrap();
    let sid = first.run["session_id"].as_str().unwrap();
    assert_eq!(first.run["selection"], json!([]));
    send("pending")?;
    set(&read);
    db.finish(&first, "completed", json!({}))?;
    db.deliver_waiting_matters(None)?;
    let second = db.claim("reader", 120)?.unwrap();
    assert_eq!(second.run["session_id"], sid);
    assert_eq!(second.run["selection"], read);
    assert_eq!(db.get("qa", "session", sid)?["selection"], read);
    let pins = &second.run["oi_bindings"];
    assert_eq!(pins.as_array().unwrap().len(), 1);
    assert_eq!(pins[0]["id"], "office.docs.read");
    assert_eq!(
        db.get("qa", "run", first.run["id"].as_str().unwrap())?["selection"],
        json!([])
    );
    let start_work = db.post_event("qa", json!({"type":"message","text":"work"}), None)?;
    let d = db.deliver(
        "qa",
        start_work["id"].as_str().unwrap(),
        json!({"action":"start_run","target":{"session_id":work["id"]}}),
        None,
    )?;
    let ordinary = db.claim("reader", 120)?.unwrap();
    assert_eq!(ordinary.run["id"], d["run_id"]);
    assert_eq!(ordinary.run["selection"], json!([]));
    db.finish(&ordinary, "completed", json!({}))?;
    set(&json!([]));
    let (live, _) = c.run_tools("qa", false, "worker", &second.run).unwrap();
    assert!(!array(&live).any(|t| t["source"] == "oi"));
    db.finish(&second, "completed", json!({}))?;
    send("third")?;
    let third = db.claim("reader", 120)?.unwrap();
    assert_eq!(third.run["session_id"], sid);
    assert_eq!(third.run["selection"], json!([]));
    assert_eq!(third.run["oi_bindings"], json!([]));
    assert_eq!(
        &db.get("qa", "run", second.run["id"].as_str().unwrap())?["oi_bindings"],
        pins
    );
    Ok(())
}

#[test]
fn agent_and_session_choose_members_without_ambient_access() {
    let (_home, c) = oi_fixture();
    let agent = c.create_agent("qa", true, json!({"id":"worker"})).unwrap();
    assert!(c.capabilities_for("qa", false, "worker", true).is_err());
    assert_eq!(
        c.capabilities_for("qa", false, "worker", false).unwrap(),
        json!([])
    );
    let rows = c.capabilities_for("qa", true, "worker", true).unwrap();
    let reference = |app: &str| array(&rows).find(|r| r["app"] == app).unwrap()["ref"].clone();
    let docs = reference("docs");
    let browser = reference("browser");
    let allowed = json!([{"ref":docs},{"ref":browser,"actions":["read"]}]);
    let defaults = json!([{"ref":docs,"actions":["write"]}]);
    for input in [
        json!({"allowed_selection":allowed}),
        json!({"spec":{"allowed_selection":allowed}}),
    ] {
        let mut input = input;
        input["id"] = json!("forged");
        assert!(c.create_agent("qa", false, input).is_err());
    }
    assert!(
        c.patch_agent("qa", false, "worker", json!({"allowed_selection":allowed}))
            .is_err()
    );
    assert!(
        c.prepare_selection(&agent, None, &json!({"selection":defaults}))
            .is_err()
    );
    let a = c
        .patch_agent(
            "qa",
            true,
            "worker",
            json!({"allowed_selection":allowed,"default_selection":defaults}),
        )
        .unwrap();
    let rows = c.capabilities_for("qa", false, "worker", false).unwrap();
    let item = array(&rows).find(|r| r["ref"] == browser).unwrap();
    assert_eq!(item["whole"], false);
    assert_eq!(item["actions"].as_array().unwrap().len(), 1);
    assert_eq!(
        c.prepare_selection(&a, None, &json!({})).unwrap()["selection"],
        defaults
    );
    assert_eq!(
        c.prepare_selection(&a, None, &json!({"selection":[]}))
            .unwrap()["selection"],
        json!([])
    );
    for input in [
        json!({"selection":[{"ref":browser}]}),
        json!({"selection":[{"ref":browser,"actions":["read","write"]}]}),
        json!({"selection":[{"ref":docs,"actions":["read","read"]}]}),
        json!({"selection":[{"ref":docs,"actions":[]}]}),
        json!({"selection":[{"ref":docs},{"ref":docs}]}),
        json!({"selection":[{"ref":"office.docs"}]}),
        json!({"services":[]}),
        json!({"workspaces":[]}),
        json!({"workspace":null}),
    ] {
        assert!(c.prepare_selection(&a, None, &input).is_err(), "{input}");
    }
    assert!(
        c.patch_agent(
            "qa",
            false,
            "worker",
            json!({"default_selection":[{"ref":browser}]})
        )
        .is_err()
    );
    for old_binding in [
        json!({"grants":{"tools":["office.docs.read"]}}),
        json!({"grants":{"toolsets":["office.docs"]}}),
        json!({"tools":[{"tool":"office.docs.read"}]}),
        json!({"tools":[{"toolset":"office.docs"}]}),
    ] {
        assert!(c.patch_agent("qa", true, "worker", old_binding).is_err());
    }
    let new = c
        .prepare_selection(&a, None, &json!({"selection":allowed}))
        .unwrap();
    let forged = json!({"selection":[{"ref":docs,"actions":["invented"]}]});
    assert!(c.prepare_selection(&a, Some(&new), &forged).is_err());
    assert!(
        c.patch_agent(
            "qa",
            true,
            "worker",
            json!({"allowed_selection":forged["selection"]})
        )
        .is_err()
    );
    let old = c.freeze_selection(&a, &new).unwrap();
    let contains = |snapshot: &Value, name: &str| {
        let (dir, _) = c.run_tools("qa", false, "worker", snapshot).unwrap();
        array(&dir).any(|t| t["id"] == name)
    };
    assert!(contains(&old, "office.browser.read"));
    assert!(!contains(&old, "office.browser.write"));
    let next = c
        .patch_agent(
            "qa",
            true,
            "worker",
            json!({"allowed_selection":[{"ref":docs}]}),
        )
        .unwrap();
    assert!(!contains(&old, "office.browser.read"));
    assert!(contains(&old, "office.docs.write"));
    assert_eq!(
        c.prepare_selection(&next, Some(&new), &json!({})).unwrap(),
        new
    );
    assert!(c.prepare_selection(&next, None, &new).is_err());
    let updated = c
        .prepare_selection(&next, Some(&new), &json!({"selection":defaults}))
        .unwrap();
    assert!(!contains(&updated, "office.docs.read"));
    assert!(contains(&updated, "office.docs.write"));
}

#[test]
fn owner_review_is_live_for_authorization_restored_runs_and_code_delegation() {
    let (_home, mut c) = oi_fixture();
    c.create_agent("qa", true, json!({"id":"operator"}))
        .unwrap();
    let rows = c.capabilities_for("qa", true, "operator", true).unwrap();
    let docs = array(&rows).find(|r| r["app"] == "docs").unwrap()["ref"].clone();
    let selected = json!([{"ref":docs,"actions":["read"]}]);
    let agent = c
        .patch_agent(
            "qa",
            true,
            "operator",
            json!({"allowed_selection":selected,"default_selection":selected}),
        )
        .unwrap();
    let frozen = c
        .freeze_selection(
            &agent,
            &c.prepare_selection(&agent, None, &json!({})).unwrap(),
        )
        .unwrap();
    let (before, _) = c.run_tools("qa", false, "operator", &frozen).unwrap();
    let id = "office.docs.read";
    let original = c.authorize("qa", false, "operator", id, &before).unwrap();
    let ep: crate::store::native::Endpoint =
        serde_json::from_value(json!({"realm":"lab","endpoint":"loopback","peer":"code",
        "executor":{"local_instances":["docs"]}}))
        .unwrap();
    assert!(ep.local_dispatch(&original));
    c.first_use =
        Arc::new(serde_json::from_value(json!({"qa":{"require_approval":true}})).unwrap());
    assert!(!c.review_oi("another"));
    let (restored, _) = c.run_tools("qa", false, "operator", &frozen).unwrap();
    let restored_tool = array(&restored).find(|t| t["id"] == id).unwrap();
    assert_eq!(restored_tool["requires_approval"], true);
    assert_eq!(
        c.authorize("qa", false, "operator", id, &before).unwrap()["requires_approval"],
        true
    );
    let live = c
        .delegation_directory("qa", "operator", &before, &frozen)
        .unwrap();
    let child = live.iter().find(|t| t["id"] == id).unwrap();
    assert_eq!(child["requires_approval"], true);
    assert!(!ep.local_dispatch(child));
    assert!(!live.iter().any(|t| t["id"] == "office.docs.write"));
    assert!(live.iter().filter(|t| t["source"] != "oi").all(|t| {
        array(&before)
            .any(|p| p["id"] == t["id"] && p["requires_approval"] == t["requires_approval"])
    }));
}

#[test]
fn empty_connection_discovery_is_available_without_pairing_or_a_workspace() {
    let home = tempfile::tempdir().unwrap();
    let c = Catalog::open(home.path()).unwrap();
    c.save(
        "plugin",
        "remote",
        json!({"id":"remote","enabled":true,
        "package":"internal-tools","version":crate::catalog::OI_VERSION}),
        None,
        None,
    )
    .unwrap();
    c.save(
        "settings",
        "remote",
        json!({"transport":"oi-http","base_url":"https://example.invalid",
        "ois_instance_id":"remote"}),
        None,
        None,
    )
    .unwrap();
    let agent = c
        .create_agent(
            "qa",
            true,
            json!({"id":"blank","allowed_selection":[],"default_selection":[]}),
        )
        .unwrap();
    let tools = c.selected_tools(&agent).unwrap();
    assert!(array(&tools).any(|t| t["id"] == "discover_capabilities"));
    assert!(!array(&tools).any(|t| t["id"] == "device_apps" || t["source"] == "oi"));
    let run = json!({"id":"r","session_id":"s","agent_id":"blank","owner":"qa","selection":[],"oi_bindings":[]});
    let state = c
        .discover_capabilities(&run, &json!({}), &json!({"query":"deployment"}))
        .unwrap();
    assert_eq!(state["status"], "no_visible_capabilities");
    assert_eq!(state["items"], json!([]));
    assert!(!state.to_string().contains("example.invalid"));
}

#[test]
fn fixed_session_discovers_only_active_pins_even_when_selection_matches_defaults() {
    let (_home, mut c) = oi_fixture();
    c.create_agent("qa", true, json!({"id":"worker"})).unwrap();
    let rows = c.capabilities_for("qa", true, "worker", true).unwrap();
    let key = |app: &str| array(&rows).find(|r| r["app"] == app).unwrap()["ref"].clone();
    let docs = key("docs");
    let browser = key("browser");
    let selection = json!([{"ref":docs,"actions":["read"]}]);
    let agent = c
        .patch_agent(
            "qa",
            true,
            "worker",
            json!({
                "allowed_selection":[{"ref":docs,"actions":["read"]},{"ref":browser}],
                "default_selection":selection
            }),
        )
        .unwrap();
    c.first_use = Arc::new(
        serde_json::from_value(json!({"qa":{"discover":[{"ref":docs,"actions":["write"]}]}}))
            .unwrap(),
    );
    let defaults = json!({"id":"s","agent_id":"worker","selection":selection});
    let mut run = c.freeze_selection(&agent, &defaults).unwrap();
    merge(
        &mut run,
        &json!({"owner":"qa","id":"r","session_id":"s","agent_id":"worker"}),
    );
    let broad = c
        .discover_capabilities(&run, &defaults, &json!({}))
        .unwrap();
    for status in ["active", "available", "requestable"] {
        assert!(
            array(&broad["items"]).any(|r| array(&r["actions"]).any(|a| a["status"] == status))
        );
    }

    let mut fixed = defaults.clone();
    fixed["_selection_version"] = json!("explicit");
    let narrow = c.discover_capabilities(&run, &fixed, &json!({})).unwrap();
    assert_eq!(array(&narrow["items"]).count(), 1);
    let row = &narrow["items"][0];
    assert_eq!(row["ref"], docs);
    assert_eq!(array(&row["actions"]).count(), 1);
    assert_eq!(row["actions"][0]["id"], "read");
    assert_eq!(row["actions"][0]["status"], "active");
    let miss = c
        .discover_capabilities(&run, &fixed, &json!({"query":"browser"}))
        .unwrap();
    assert_eq!(miss["status"], "no_matching_capability");
    assert_eq!(miss["visible"]["items"][0]["ref"], docs);
    for forbidden in ["browser", "write", "request_access", "select_capabilities"] {
        assert!(!miss.to_string().contains(forbidden));
    }

    let check_fixed = |directory: &Value| {
        let access: Vec<_> = array(directory)
            .filter(|t| Catalog::access_tool(t))
            .collect();
        assert_eq!(access.len(), 1);
        assert_eq!(access[0]["id"], "discover_capabilities");
        assert!(
            access[0]["description"]
                .as_str()
                .unwrap()
                .contains("fixed selection")
        );
        assert!(!access[0].to_string().contains("request_access"));
        assert!(!access[0].to_string().contains("select_capabilities"));
    };
    let (tools, _) = c.run_tools("qa", false, "worker", &defaults).unwrap();
    assert_eq!(array(&tools).filter(|t| Catalog::access_tool(t)).count(), 3);
    let mut persisted = tools.as_array().unwrap().clone();
    c.describe_hosts(&run, &fixed, &mut persisted, false);
    check_fixed(&Value::Array(persisted));
    check_fixed(&c.run_tools("qa", false, "worker", &fixed).unwrap().0);
    check_fixed(
        &c.preview_selection(&agent, Some(&fixed), &json!({}))
            .unwrap(),
    );
    check_fixed(
        &c.preview_selection(&agent, None, &json!({"selection":[]}))
            .unwrap(),
    );

    // A live edit cannot reveal a new route under an old Run, or revive a removed one.
    for changed in [json!([]), json!([{"ref":browser}])] {
        fixed["selection"] = changed;
        let empty = c.discover_capabilities(&run, &fixed, &json!({})).unwrap();
        assert_eq!(empty["status"], "no_visible_capabilities");
        assert_eq!(empty["items"], json!([]));
        assert!(!empty.to_string().contains("pairing"));
    }
}

#[test]
fn access_discovery_and_temporary_routes_follow_the_run_only() {
    let (_home, mut c) = oi_fixture();
    let actor = c.create_agent("qa", true, json!({"id":"first"})).unwrap();
    let rows = c.capabilities_for("qa", true, "first", true).unwrap();
    let docs = array(&rows).find(|r| r["app"] == "docs").unwrap()["ref"].clone();
    let manager = array(&rows).find(|r| r["app"] == "manage").unwrap()["ref"].clone();
    c.first_use = Arc::new(
        serde_json::from_value(
            json!({"qa":{"discover":[{"ref":docs,"actions":["write"]},{"ref":manager}]}}),
        )
        .unwrap(),
    );
    let session = json!({"id":"s","agent_id":"first","selection":[]});
    let run = json!({"id":"r","session_id":"s","agent_id":"first","owner":"qa","selection":[],"oi_bindings":[]});
    let v = c.discover_capabilities(&run, &session, &json!({})).unwrap();
    assert_eq!(array(&v["items"]).count(), 1);
    assert_eq!(v["items"][0]["ref"], docs);
    let acts = &v["items"][0]["actions"];
    assert_eq!(array(acts).count(), 1);
    assert_eq!(acts[0]["status"], "requestable");
    let mut call = json!({"id":"c","entry":"direct","directory":[],"tool_id":"select_capabilities",
        "arguments":{"ref":docs,"actions":["write"],"reason":"new document"}});
    assert!(c.access_plan(&run, &session, &call).is_err());
    call["tool_id"] = "request_access".into();
    for invalid in [
        json!({"actions":["read"]}),
        json!({"ref":manager}),
        json!({"reason":"   "}),
        json!({"actions":[]}),
    ] {
        let mut attempt = call.clone();
        merge(&mut attempt["arguments"], &invalid);
        assert!(c.access_plan(&run, &session, &attempt).is_err());
    }
    let mut fixed = session.clone();
    fixed["_selection_version"] = "explicit".into();
    assert!(c.access_plan(&run, &fixed, &call).is_err());
    let (review, selection, _) = c.access_plan(&run, &session, &call).unwrap();
    assert_eq!(review["needs_admin"], true);
    let mut active = run.clone();
    merge(&mut active, &selection);
    let (tools, _) = c.run_tools("qa", false, "first", &active).unwrap();
    let temporary = array(&tools).find(|v| v["source"] == "oi").unwrap();
    let action = string(temporary, "id").unwrap();
    assert!(
        c.authorize("qa", false, "first", action, temporary)
            .is_err()
    );
    assert!(
        c.authorize_scoped("qa", false, "first", action, temporary, &active)
            .is_ok()
    );
    assert!(Catalog::check_access_args(&active, temporary, &json!({})).is_ok());
    assert!(Catalog::effective_session(&active, &fixed).is_err());
    assert_eq!(actor, c.get_agent("qa", false, "first").unwrap());
    for (key, bad) in [
        ("id", json!("another-run")),
        ("owner", json!("another-owner")),
        ("agent_id", json!("another")),
    ] {
        let mut forged = active.clone();
        forged[key] = bad;
        assert!(
            c.authorize_scoped("qa", false, "first", action, temporary, &forged)
                .is_err()
        );
    }
    c.first_use = Default::default();
    assert!(
        c.authorize_scoped("qa", false, "first", action, temporary, &active)
            .is_err()
    );
}

#[test]
fn approved_file_is_a_new_leaf_and_pins_its_action() {
    let t = json!({"source":"oi","id":"t","target":"win/files","revision":"v1","capability_ref":"files",
        "binding":{"member":"write","source":{"action":"write_file"}}});
    let run = json!({"capability_access":{"grants":[{"ref":"files","actions":["write"]}],
        "create_only":{"files":"a.docx"},"bindings":{"files":{"write":["t","v1",null,null,"win/files"]}}}});
    let verify = |v: &Value| Catalog::check_access_args(&run, &t, v);
    let good = json!({"path":"a.docx","mode":"create"});
    assert!(verify(&good).is_ok());
    for path in [
        "another.docx",
        "../a.docx",
        "sub/a.docx",
        "D:\\a.docx",
        "a.docx:extra",
        "a.docx.",
    ] {
        assert!(verify(&json!({"path":path,"mode":"create"})).is_err());
    }
    assert!(verify(&json!({"path":"a.docx","mode":"replace"})).is_err());
    let mut stale = t.clone();
    stale["revision"] = "v2".into();
    assert!(Catalog::check_access_args(&run, &stale, &good).is_err());
}
