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
fn chat_and_existing_work_sessions_share_agent_tools_without_rewriting_active_runs()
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
    let work = db.create_session("qa", json!({"agent_id":"worker"}))?;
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
    assert!(db.get("qa", "session", sid)?.get("selection").is_none());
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
    assert_eq!(ordinary.run["selection"], read);
    assert_eq!(&ordinary.run["oi_bindings"], pins);
    assert!(
        db.get("qa", "session", work["id"].as_str().unwrap())?
            .get("selection")
            .is_none()
    );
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
fn existing_matters_follow_agent_grants_and_revocation() -> crate::store::Result<()> {
    let (home, c) = oi_fixture();
    let db =
        crate::store::Store::open(home.path().join("state/loom.db"))?.with_catalog(c.clone())?;
    c.create_agent("qa", true, json!({"id":"worker","work_mode":"matter"}))
        .unwrap();
    let rows = c.capabilities_for("qa", true, "worker", true).unwrap();
    let docs = array(&rows).find(|r| r["app"] == "docs").unwrap()["ref"].clone();
    let read = json!([{"ref":docs,"actions":["read"]}]);
    let mut heads = vec![];
    for mid in ["project-a", "project-b"] {
        let matter = db.bind_matter(
            "qa",
            "worker",
            &json!({"matter_id":mid,"title":mid,"goal":"Read pending input"}),
        )?;
        heads.push((mid, matter["session_id"].clone()));
    }
    assert_ne!(heads[0].1, heads[1].1);
    for choices in [json!([]), read, json!([])] {
        c.patch_agent(
            "qa",
            true,
            "worker",
            json!({
                "allowed_selection":choices,"default_selection":choices
            }),
        )
        .unwrap();
        for (mid, sid) in &heads {
            let event = db.post_event(
                "qa",
                json!({"type":"message","source":"user","content":"continue"}),
                None,
            )?;
            db.post_matter_input("qa", "worker", mid, &json!({"event_id":event["id"]}), None)?;
            db.deliver_waiting_matters(None)?;
            let work = db.claim("reader", 120)?.unwrap();
            assert_eq!(&work.run["session_id"], sid);
            assert_eq!(work.run["selection"], choices);
            let (tools, _) = c.run_tools("qa", false, "worker", &work.run).unwrap();
            assert_eq!(
                array(&tools).any(|t| t["id"] == "office.docs.read"),
                choices != json!([])
            );
            db.finish(&work, "completed", json!({}))?;
        }
    }
    Ok(())
}

#[test]
fn agent_selects_members_without_ambient_access() {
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
    assert_eq!(c.freeze_selection(&agent).unwrap()["selection"], json!([]));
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
    assert_eq!(c.freeze_selection(&a).unwrap()["selection"], defaults);
    for input in [
        json!({"default_selection":[{"ref":browser}]}),
        json!({"default_selection":[{"ref":browser,"actions":["read","write"]}]}),
        json!({"default_selection":[{"ref":docs,"actions":["read","read"]}]}),
        json!({"default_selection":[{"ref":docs,"actions":[]}]}),
        json!({"default_selection":[{"ref":docs},{"ref":docs}]}),
        json!({"default_selection":[{"ref":"office.docs"}]}),
        json!({"services":[]}),
        json!({"workspaces":[]}),
        json!({"workspace":null}),
    ] {
        assert!(
            c.patch_agent("qa", true, "worker", input.clone()).is_err(),
            "{input}"
        );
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
    let expanded = c
        .patch_agent("qa", true, "worker", json!({"default_selection":allowed}))
        .unwrap();
    let forged = json!({"selection":[{"ref":docs,"actions":["invented"]}]});
    assert!(
        c.patch_agent(
            "qa",
            true,
            "worker",
            json!({"default_selection":forged["selection"]})
        )
        .is_err()
    );
    assert!(
        c.patch_agent(
            "qa",
            true,
            "worker",
            json!({"allowed_selection":forged["selection"]})
        )
        .is_err()
    );
    let old = c.freeze_selection(&expanded).unwrap();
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
            json!({"allowed_selection":[{"ref":docs}],"default_selection":defaults}),
        )
        .unwrap();
    assert!(!contains(&old, "office.browser.read"));
    assert!(contains(&old, "office.docs.write"));
    let updated = c.freeze_selection(&next).unwrap();
    assert!(!contains(&updated, "office.docs.read"));
    assert!(contains(&updated, "office.docs.write"));
}

#[test]
fn publisher_approval_survives_restored_runs_and_code_delegation() {
    let (_home, c) = oi_fixture();
    let id = "office.docs.read";
    let mut published = c.get("tool", id).unwrap();
    published["requires_approval"] = true.into();
    c.save("tool", id, published, None, None).unwrap();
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
    let frozen = c.freeze_selection(&agent).unwrap();
    let (before, _) = c.run_tools("qa", false, "operator", &frozen).unwrap();
    let original = c.authorize("qa", false, "operator", id, &before).unwrap();
    let ep: crate::store::native::Endpoint =
        serde_json::from_value(json!({"realm":"lab","endpoint":"loopback","peer":"code",
        "executor":{"local_instances":["docs"]}}))
        .unwrap();
    assert!(!ep.local_dispatch(&original));
    assert!(
        serde_json::from_value::<crate::store::native::Endpoint>(
            json!({"realm":"lab","endpoint":"loopback","peer":"code","approval_instances":["docs"]})
        )
        .is_err()
    );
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
    assert!(array(&tools).any(|t| t["id"] == "remote_agent.inspect"));
    assert!(!array(&tools).any(|t| t["id"] == "device_apps" || t["source"] == "oi"));
    let run = json!({"id":"r","session_id":"s","agent_id":"blank","owner":"qa","selection":[],"oi_bindings":[]});
    let state = c
        .discover_capabilities(&run, &json!({"query":"deployment"}))
        .unwrap();
    assert_eq!(state["status"], "no_visible_capabilities");
    assert_eq!(state["items"], json!([]));
    assert!(!state.to_string().contains("example.invalid"));
}

#[test]
fn agent_discovery_is_shared_but_delegated_context_stays_within_run_pins() {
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
    let mut run = c.freeze_selection(&agent).unwrap();
    merge(
        &mut run,
        &json!({"owner":"qa","id":"r","session_id":"s","agent_id":"worker"}),
    );
    let broad = c.discover_capabilities(&run, &json!({})).unwrap();
    for status in ["allow", "ask"] {
        assert!(
            array(&broad["items"]).any(|r| array(&r["actions"]).any(|a| a["status"] == status))
        );
    }

    assert!(array(&broad["items"]).any(|r| r["ref"] == browser));
    run["context_branch"] = json!({"id":"limited"});
    let narrow = c.discover_capabilities(&run, &json!({})).unwrap();
    assert_eq!(array(&narrow["items"]).count(), 1);
    let row = &narrow["items"][0];
    assert_eq!(row["ref"], docs);
    assert_eq!(array(&row["actions"]).count(), 1);
    assert_eq!(row["actions"][0]["id"], "read");
    assert_eq!(row["actions"][0]["status"], "allow");
    assert_eq!(row["actions"][0]["active"], true);
    let miss = c
        .discover_capabilities(&run, &json!({"query":"browser"}))
        .unwrap();
    assert_eq!(miss["status"], "no_matching_capability");
    assert_eq!(miss["visible"]["items"][0]["ref"], docs);
    for forbidden in ["browser", "write", "request_access", "select_capabilities"] {
        assert!(!miss.to_string().contains(forbidden));
    }

    let mut directory = c
        .run_tools("qa", false, "worker", &run)
        .unwrap()
        .0
        .as_array()
        .unwrap()
        .clone();
    c.describe_hosts(&run, &mut directory, false);
    assert!(!directory.iter().any(|t| t["id"] == "remote_agent.access"));
    run["oi_bindings"] = json!([]);
    assert_eq!(
        c.discover_capabilities(&run, &json!({})).unwrap()["status"],
        "no_visible_capabilities"
    );
}

#[test]
fn asking_for_several_tools_returns_a_choice_without_granting_any() {
    let (_home, mut c) = oi_fixture();
    c.create_agent("qa", true, json!({"id":"first"})).unwrap();
    let rows = c.capabilities_for("qa", true, "first", true).unwrap();
    let docs = array(&rows).find(|r| r["app"] == "docs").unwrap()["ref"].clone();
    c.first_use =
        Arc::new(serde_json::from_value(json!({"qa":{"discover":[{"ref":docs}]}})).unwrap());
    let session = json!({"id":"s","agent_id":"first"});
    let run = json!({"id":"r","session_id":"s","agent_id":"first","owner":"qa","selection":[],"oi_bindings":[]});
    let call = json!({"id":"c","entry":"direct","directory":[],"tool_id":"remote_agent.access",
        "arguments":{"ref":docs,"actions":["read","write"],"reason":"edit document"}});
    let (review, selection, receipt) = c.access_plan(&run, &session, &call).unwrap();
    assert!(review.is_null() && selection.is_null());
    assert_eq!(receipt["status"], "choose_one");
    assert_eq!(receipt["changed"], false);
    assert_eq!(receipt["actions"], json!(["read", "write"]));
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
    let session = json!({"id":"s","agent_id":"first"});
    let run = json!({"id":"r","session_id":"s","agent_id":"first","owner":"qa","selection":[],"oi_bindings":[]});
    let v = c.discover_capabilities(&run, &json!({})).unwrap();
    assert_eq!(array(&v["items"]).count(), 1);
    assert_eq!(v["items"][0]["ref"], docs);
    let acts = &v["items"][0]["actions"];
    assert_eq!(array(acts).count(), 1);
    assert_eq!(acts[0]["status"], "ask");
    let call = json!({"id":"c","entry":"direct","directory":[],"tool_id":"remote_agent.access",
        "arguments":{"ref":docs,"actions":["write"],"reason":"new document"}});
    assert_eq!(
        c.access_plan(&run, &session, &call).unwrap().0["needs_admin"],
        true
    );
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
    let wrong = json!({"id":"other","agent_id":"first"});
    assert!(c.access_plan(&run, &wrong, &call).is_err());
    let (review, selection, _) = c.access_plan(&run, &session, &call).unwrap();
    assert_eq!(review["needs_admin"], true);
    assert_eq!(review["members"], json!(["write"]));
    if let Some(name) = acts[0]["model_name"].as_str() {
        let mut by_name = call.clone();
        by_name["arguments"]["actions"] = json!([name]);
        assert_eq!(c.access_plan(&run, &session, &by_name).unwrap().0, review);
    }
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
    assert!(Catalog::check_access_binding(&active, temporary).is_ok());
    let repeated = json!({"tool_id":"remote_agent.access","entry":"direct","batch_size":2,
        "arguments":{"ref":docs,"actions":["write"]}});
    let (_, selection, receipt) = c.access_plan(&active, &session, &repeated).unwrap();
    assert!(selection.is_null());
    assert_eq!(receipt["unchanged"], true);
    assert_eq!(receipt["status"], "allow");
    assert_eq!(receipt["active"], true);
    assert!(c.access_plan(&run, &session, &repeated).is_err());
    assert!(c.access_plan(&active, &wrong, &repeated).is_err());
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
fn binding_revision_is_pinned_without_inspecting_business_arguments() {
    let mut t = json!({"source":"oi","id":"t","target":"win/files","revision":"v1","capability_ref":"files",
        "binding":{"member":"write","source":{"action":"write_file"}}});
    let run = json!({"capability_access":{"grants":[{"ref":"files","actions":["write"]}],
        "bindings":{"files":{"write":["t","v1",null,null,"win/files"]}}}});
    assert!(Catalog::check_access_binding(&run, &t).is_ok());
    t["revision"] = "v2".into();
    assert!(Catalog::check_access_binding(&run, &t).is_err());
}

#[test]
fn initial_assistant_has_a_single_durable_grant_without_name_magic() {
    let home = tempfile::tempdir().unwrap();
    let c = Catalog::open(home.path()).unwrap();
    c.initialize_assistant("qa").unwrap();
    c.initialize_assistant("qa").unwrap();
    let initial = c.get_agent("qa", false, "assistant").unwrap();
    assert_eq!(initial["name"], "Loom");
    assert_eq!(initial["capability_mode"], "full");
    assert_eq!(array(&c.list_agents("qa", false).unwrap()).count(), 1);
    let normal = c
        .create_agent("qa", false, json!({"id":"new","name":"Loom"}))
        .unwrap();
    assert_eq!(normal["capability_mode"], "standard");
    assert_eq!(management::self_fields(&normal), ["instructions.self"]);
    let tools = c.tools("qa", false, "new").unwrap();
    for key in agent_tools::NAMES
        .iter()
        .copied()
        .chain(["set_wakeup", "sessions.history"])
    {
        assert!(array(&tools).any(|t| t["id"] == key), "{key}");
    }
    assert!(!array(&tools).any(|t| t["id"].as_str().unwrap().starts_with("self.")));
    let db = crate::store::Store::open(home.path().join("state/loom.db")).unwrap();
    drop(db);
    for key in ["assistant", "new"] {
        c.delete_agent("qa", true, key, &json!({})).unwrap();
    }
    let reopened = Catalog::open(home.path()).unwrap();
    reopened.initialize_assistant("qa").unwrap();
    assert_eq!(reopened.list_agents("qa", true).unwrap(), json!([]));
}

#[test]
fn embedded_owner_keeps_the_host_tool_ceiling_and_its_own_provisioning() {
    let home = tempfile::tempdir().unwrap();
    let mut c = Catalog::open(home.path()).unwrap();
    c.builtin_limits = Arc::new(BTreeMap::from([(
        "one".to_owned(),
        BTreeSet::from(["set_wakeup".to_owned(), "remote_agent.inspect".to_owned()]),
    )]));
    c.initialize_assistant("one").unwrap();
    assert_eq!(c.list_agents("one", false).unwrap(), json!([]));
    for mode in ["standard", "full"] {
        let a = c
            .create_agent("one", true, json!({"id":mode,"capability_mode":mode}))
            .unwrap();
        let tools = c.selected_tools(&a).unwrap();
        let visible = array(&tools)
            .map(|t| t["id"].as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            visible,
            BTreeSet::from(["set_wakeup", "remote_agent.inspect"])
        );
    }
}

#[test]
fn full_follows_publications_and_keeps_custom_choices() {
    let (_home, c) = oi_fixture();
    for forged in [
        json!({"id":"rogue","capability_mode":"full"}),
        json!({"id":"rogue","spec":{"capability_mode":"full"}}),
        json!({"id":"rogue","capability_mode":"new_mode"}),
    ] {
        assert!(c.create_agent("qa", false, forged).is_err());
    }
    let old = c
        .create_agent(
            "qa",
            true,
            json!({"id":"worker","allowed_selection":[],"default_selection":[]}),
        )
        .unwrap();
    let enable = json!({"capability_mode":"full"});
    assert!(
        c.patch_agent("qa", false, "worker", enable.clone())
            .is_err()
    );
    let full = c.patch_agent("qa", true, "worker", enable).unwrap();
    assert_eq!(full["allowed_selection"], old["allowed_selection"]);
    assert!(
        c.patch_agent("qa", false, "worker", json!({"description":"operator"}))
            .is_ok()
    );
    let snapshot = c.freeze_selection(&full).unwrap();
    let contains = |record: &Value, id: &str| array(&record["oi_bindings"]).any(|t| t["id"] == id);
    assert!(contains(&snapshot, "office.docs.read"));
    assert!(!contains(&snapshot, "office.manage.read"));
    assert_eq!(
        snapshot["selection"],
        c.agent_details("qa", false, "worker").unwrap()["effective_default_selection"]
    );
    let mut doc = c.get("tool", "office.docs.read").unwrap();
    doc["id"] = "office.docs.new".into();
    doc["binding"]["member"] = "new".into();
    doc["binding"]["source"]["action"] = "new".into();
    c.save("tool", "office.docs.new", doc, None, None).unwrap();
    let mut set = c.get("toolset", "office.docs").unwrap();
    set["members"]
        .as_array_mut()
        .unwrap()
        .push("office.docs.new".into());
    c.save("toolset", "office.docs", set, None, None).unwrap();
    assert!(!contains(&snapshot, "office.docs.new"));
    assert!(contains(
        &c.freeze_selection(&full).unwrap(),
        "office.docs.new"
    ));
    let custom = c
        .patch_agent("qa", true, "worker", json!({"capability_mode":"custom"}))
        .unwrap();
    assert_eq!(custom["allowed_selection"], old["allowed_selection"]);
    assert_eq!(
        c.capabilities_for("qa", false, "worker", false).unwrap(),
        json!([])
    );
    assert!(
        !array(&c.run_tools("qa", false, "worker", &snapshot).unwrap().0)
            .any(|v| v["source"] == "oi")
    );
    let standard = c
        .patch_agent("qa", true, "worker", json!({"capability_mode":"standard"}))
        .unwrap();
    assert_eq!(standard["capability_mode"], "standard");
    assert_eq!(standard["tools"], modes::standard_tools());
    assert_eq!(management::self_fields(&standard), ["instructions.self"]);
}

#[test]
fn upgrade_preserves_agent_identity_selection_and_history_without_granting_new_authority() {
    let home = tempfile::tempdir().unwrap();
    let c = Catalog::open(home.path()).unwrap();
    let old_agent = json!({
        "capability_mode":"full","effective_default_selection":["untrusted"],
        "owner":"qa","id":"assistant","name":"Loom","template":{"id":"standard","source":"loom"},
        "tools":[{"toolset":"loom.daily"},{"toolset":"loom.self"},{"tool":"self.get"}],
        "allowed_selection":[],"default_selection":[],"instructions":{"owner":"keep","self":"work"},
        "grants":{"tools":["self.get","custom.tool"],"operations":["self.update","custom.action"]}
    });
    let path = c.agent_path("assistant").unwrap();
    let old = c
        .save(
            "agent",
            "assistant",
            management::normalized(old_agent).unwrap(),
            Some(""),
            Some(&path),
        )
        .unwrap();
    // Model a database last opened before the catalog capability migration.
    c.db()
        .unwrap()
        .execute(
            "DELETE FROM catalog_steps WHERE step='capability-modes'",
            [],
        )
        .unwrap();
    let upgraded = Catalog::open(home.path()).unwrap();
    upgraded.initialize_assistant("qa").unwrap();
    let migrated = upgraded.get_agent("qa", false, "assistant").unwrap();
    assert_eq!(migrated["capability_mode"], "custom");
    assert!(migrated.get("effective_default_selection").is_none());
    assert_eq!(migrated["tools"], json!([{"toolset":"loom.daily"}]));
    assert_eq!(
        migrated["grants"],
        json!({"tools":["custom.tool"],"operations":["custom.action"]})
    );
    assert_eq!(migrated["system_prompt"], old["system_prompt"]);
    assert_eq!(migrated["default_selection"], old["default_selection"]);
    assert!(management::self_fields(&migrated).is_empty());
    assert!(
        array(&upgraded.tools("qa", false, "assistant").unwrap()).any(|t| t["id"] == "set_wakeup")
    );
    assert_eq!(
        upgraded
            .version("agent", "assistant", old["revision"].as_str().unwrap())
            .unwrap(),
        old
    );
    let declaration: Value = serde_yaml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(declaration["tools"], migrated["tools"]);
    assert_eq!(declaration["capability_mode"], "custom");
    assert!(
        upgraded
            .patch_agent(
                "qa",
                true,
                "assistant",
                json!({"tools":[{"toolset":"loom.self"}]})
            )
            .is_err()
    );
    drop(upgraded);
    assert_eq!(
        Catalog::open(home.path())
            .unwrap()
            .get_agent("qa", false, "assistant")
            .unwrap(),
        migrated
    );
}

#[test]
fn peer_discovers_only_the_connected_action_and_ban_invalidates_a_live_directory() {
    let (home, c) = oi_fixture();
    let id = "office.docs.read";
    for key in [id, "office.docs.write"] {
        let mut t = c.get("tool", key).unwrap();
        t["binding"]["transport"] = "http".into();
        t["binding"]["app_instance"] = "docs".into();
        c.save("tool", key, t, None, None).unwrap();
    }
    c.create_agent("qa", true, json!({"id":"worker"})).unwrap();
    let rows = c.capabilities_for("qa", true, "worker", true).unwrap();
    let docs = array(&rows).find(|r| r["app"] == "docs").unwrap()["ref"].clone();
    let selected = json!([{"ref":docs,"actions":["read"]}]);
    let worker = c
        .patch_agent(
            "qa",
            true,
            "worker",
            json!({"allowed_selection":selected,"default_selection":selected}),
        )
        .unwrap();
    c.create_agent("qa", true, json!({"id":"peer","tools":[]}))
        .unwrap();
    let all = c.permission_inventory("qa", "peer").unwrap();
    let peers = all.iter().filter(|v| v["ref"] == docs).collect::<Vec<_>>();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0]["actions"], json!(["read"]));
    assert_eq!(peers[0]["status"], "ask");
    let frozen = c.freeze_selection(&worker).unwrap();
    let (snapshot, _) = c.run_tools("qa", false, "worker", &frozen).unwrap();
    c.authorize("qa", false, "worker", id, &snapshot).unwrap();
    let store = crate::store::Store::open(home.path().join("state/loom.db"))
        .unwrap()
        .with_catalog(c.clone())
        .unwrap();
    let peer = c.get_agent("qa", false, "peer").unwrap();
    let peer_read = peers[0]["id"].as_str().unwrap();
    assert!(!array(&c.selected_tools(&peer).unwrap()).any(|t| t["id"] == id));
    store
        .decide_access("qa", "peer", peer_read, "allow", &json!({}), "allow-read")
        .unwrap();
    let choices = c.capabilities_for("qa", false, "peer", false).unwrap();
    let docs_row = array(&choices).find(|r| r["ref"] == docs).unwrap();
    assert_eq!(docs_row["whole"], false);
    assert_eq!(docs_row["actions"].as_array().unwrap().len(), 1);
    assert_eq!(docs_row["actions"][0]["id"], "read");
    let pinned = c.freeze_selection(&peer).unwrap();
    let (manual_dir, _) = c.run_tools("qa", false, "peer", &pinned).unwrap();
    let granted = c.authorize("qa", false, "peer", id, &manual_dir).unwrap();
    assert_ne!(granted["requires_approval"], true);
    let delegated = c
        .delegation_directory("qa", "peer", &manual_dir, &pinned)
        .unwrap();
    let ep: crate::store::native::Endpoint = serde_json::from_value(
        json!({"realm":"lab","endpoint":"loopback","peer":"code","executor":{"local_instances":["docs"]}})
    ).unwrap();
    assert!(ep.local_dispatch(delegated.iter().find(|t| t["id"] == id).unwrap()));
    store
        .decide_access("qa", "peer", peer_read, "ask", &json!({}), "ask-read")
        .unwrap();
    assert!(!array(&c.selected_tools(&peer).unwrap()).any(|t| t["id"] == id));
    assert!(c.authorize("qa", false, "peer", id, &manual_dir).is_err());
    assert!(
        !c.delegation_directory("qa", "peer", &manual_dir, &pinned)
            .unwrap()
            .iter()
            .any(|t| t["id"] == id)
    );

    let tools = c.permission_inventory("qa", "worker").unwrap();
    let read = tools
        .iter()
        .find(|t| t["ref"] == docs && t["actions"][0] == "read")
        .unwrap();
    store
        .decide_access(
            "qa",
            "worker",
            read["id"].as_str().unwrap(),
            "ban",
            &json!({}),
            "deny-read",
        )
        .unwrap();
    let reason = c
        .authorize("qa", false, "worker", id, &snapshot)
        .unwrap_err();
    assert!(reason.contains("ban"), "{reason}");
    assert!(
        !array(&c.capabilities_for("qa", false, "worker", false).unwrap())
            .any(|row| row["ref"] == docs)
    );
    assert!(!array(&c.selected_tools(&worker).unwrap()).any(|t| t["id"] == id));
    assert!(!array(&c.run_tools("qa", false, "worker", &frozen).unwrap().0).any(|t| t["id"] == id));
    assert!(
        !c.delegation_directory("qa", "worker", &snapshot, &frozen)
            .unwrap()
            .iter()
            .any(|t| t["id"] == id)
    );
}
