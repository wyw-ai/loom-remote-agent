use super::*;

fn fixture() -> (tempfile::TempDir, Catalog) {
    let home = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(home.path())
        .unwrap()
        .with_models(["basic", "other"].map(String::from).into_iter());
    (home, catalog)
}

fn run(agent: &Value) -> Value {
    json!({"agent_id":agent["id"],"owner":agent["owner"],"agent_snapshot":agent})
}

fn call(c: &Catalog, agent: &Value, tool: &str, args: Value, key: &str) -> R<Value> {
    c.own_resource(&run(agent), &json!([]), tool, &args, key)
}

#[test]
fn work_mode_has_separate_management_permissions_and_revisions() {
    let (home, c) = fixture();
    let _db = crate::store::Store::open(home.path().join("state/loom.db")).unwrap();
    let manager = c
        .create_agent(
            "owner",
            true,
            json!({"id":"manager","capability_mode":"full"}),
        )
        .unwrap();
    let plan = |request: Value| {
        let summary = c.plan_managed_agent(&manager, &request).unwrap();
        let digest = Catalog::fingerprint(&summary);
        let reference = c
            .management_plan(&run(&manager), &json!({"request":request,"hash":digest}))
            .unwrap();
        let result = c
            .commit_managed_agent(&manager, &request, &digest, &reference)
            .unwrap();
        assert_eq!(summary["work_mode"], result["work_mode"]);
        assert_eq!(result["capability_mode"], "standard");
        assert_eq!(result["effective"]["work_mode"], "next_run");
        result
    };
    let first = plan(
        json!({"operation":"create","target":"helper","desired":{"name":"Helper","work_mode":"session"}}),
    );
    assert_eq!(first["work_mode"], "session");
    let changed =
        plan(json!({"operation":"update","target":"helper","desired":{"work_mode":"matter"}}));
    assert_eq!(changed["work_mode"], "matter");
    let worker = c.get_agent("owner", false, "helper").unwrap();
    assert_eq!(
        call(&c, &worker, "get", json!({}), "get").unwrap()["work_mode"],
        "matter"
    );
    assert!(
        c.proposed_self(&worker, &json!({"work_mode":"session"}))
            .is_err()
    );
    assert!(
        c.plan_managed_agent(
            &manager,
            &json!({"operation":"update","target":"helper","desired":{"work_mode":"auto"}})
        )
        .is_err()
    );
    let old = plan(json!({"operation":"restore","target":"helper","revision":first["revision"]}));
    assert_eq!(old["work_mode"], "session");
    assert_eq!(
        project(json!({"id":"legacy"}), &Value::Null)["work_mode"],
        "session"
    );
}

#[test]
fn published_work_mode_requires_field_delegation() {
    let (_home, c) = fixture();
    let target = c
        .create_agent("owner", false, json!({"id":"target","work_mode":"session"}))
        .unwrap();
    let mut grant = json!({"owner":"owner","agents":["target"],"fields":["description"],"read_fields":["name"]});
    let patch = json!({"target":"target","expected_revision":target["revision"],"desired":{"work_mode":"matter"}});
    assert!(remote(&c, &grant, "agent.update", patch.clone()).is_err());
    grant["fields"] = json!(["work_mode"]);
    let changed = remote(&c, &grant, "agent.update", patch).unwrap();
    assert_eq!(changed["effective"]["work_mode"], "next_run");
    assert!(changed.get("work_mode").is_none());
    grant["read_fields"] = json!(["work_mode"]);
    let read = remote(&c, &grant, "agent.read", json!({"target":"target"})).unwrap();
    assert_eq!(read["work_mode"], "matter");
    assert!(read.get("description").is_none());
}

#[test]
fn explicit_session_mode_does_not_inject_chat_matter_tools() {
    let (_home, mut c) = fixture();
    let session = json!({"agent_snapshot":{"work_mode":"session"}});
    let matter = json!({"agent_snapshot":{"work_mode":"matter"}});
    assert!(!c.standalone_chat_matters("owner", &session));
    assert!(!c.standalone_chat_matters("owner", &matter));
    assert!(c.standalone_chat_matters("owner", &json!({"agent_snapshot":{}})));
    c.builtin_limits = Arc::new(BTreeMap::from([(
        "owner".to_owned(),
        BTreeSet::from(["start_matter".to_owned(), "forward_to_matter".to_owned()]),
    )]));
    assert!(c.standalone_chat_matters("owner", &matter));
    assert!(!c.standalone_chat_matters("owner", &session));
}

#[test]
fn publishing_the_host_default_versions_only_inherited_instructions_once() {
    let (_home, c) = fixture();
    let mut previous = Vec::new();
    for (id, owner) in [
        ("inherit", Value::Null),
        ("custom", json!("old")),
        ("empty", json!("")),
    ] {
        let mut doc = normalized(json!({"owner":"u","id":id,
            "instructions":{"owner":owner,"self":"own rules"}}))
        .unwrap();
        if id == "inherit" {
            doc["system_prompt"] = json!("old\n\nown rules");
        }
        previous.push(c.save("agent", id, doc, Some(""), None).unwrap());
    }
    let db = c.db().unwrap();
    db.execute_batch("CREATE TABLE deployment_init(step TEXT PRIMARY KEY, done INTEGER NOT NULL)")
        .unwrap();
    let publish = || {
        let tx = db.unchecked_transaction().unwrap();
        Catalog::publish_default_prompt(&tx).unwrap();
        tx.commit().unwrap();
    };
    publish();
    let after = c.get("agent", "inherit").unwrap();
    assert_eq!(
        after["system_prompt"],
        format!("{}\n\nown rules", crate::store::DEFAULT_SYSTEM_PROMPT)
    );
    assert_ne!(after["revision"], previous[0]["revision"]);
    assert_eq!(
        c.version(
            "agent",
            "inherit",
            previous[0]["revision"].as_str().unwrap()
        )
        .unwrap(),
        previous[0]
    );
    let effective: String = db.query_row("SELECT json_extract(o.doc,'$.content') FROM agent_prompt_heads h JOIN objects o ON h.event_id=o.id AND o.kind='event' WHERE h.agent_id='inherit'", [], |r| r.get(0)).unwrap();
    assert_eq!(after["system_prompt"], effective);
    publish();
    assert_eq!(c.get("agent", "inherit").unwrap(), after);
    assert_eq!(c.get("agent", "custom").unwrap(), previous[1]);
    assert_eq!(c.get("agent", "empty").unwrap(), previous[2]);
}

#[test]
fn wakeup_is_inherited_but_never_overrides_an_owner_exclusion() {
    let (_home, c) = fixture();
    for (id, allowed) in [("daily", false), ("granted", true)] {
        let a = c
            .create_agent(
                "owner",
                true,
                json!({
                    "id":id, "tools":[{"toolset":"loom.daily"}],
                    "grants":{"tools": if allowed { vec!["set_wakeup"] } else { vec![] }},
                    "self_management":{"enabled":true,"fields":["tools"]}
                }),
            )
            .unwrap();
        let active =
            || array(&c.tools("owner", false, id).unwrap()).any(|v| v["id"] == "set_wakeup");
        assert!(active());
        let edit = call(
            &c,
            &a,
            "update",
            json!({
                "expected_revision":a["revision"], "patch":{"tools":["set_wakeup"]}
            }),
            "bind-wakeup",
        );
        assert!(edit.is_ok());
        assert!(active());
        c.patch_agent(
            "owner",
            true,
            id,
            json!({"basic_tools_disabled":["set_wakeup"]}),
        )
        .unwrap();
        assert!(!active());
        assert!(
            c.patch_agent("owner", false, id, json!({"basic_tools_disabled":[]}))
                .is_err()
        );
        assert!(!active());
    }
}

#[test]
fn self_writes_require_explicit_policy_even_with_old_tool_grants() {
    let (_home, c) = fixture();
    assert!(
        c.create_agent("owner", true, json!({"id":"old","template":"creator"}))
            .is_err()
    );
    let a = c
        .create_agent("owner", false, json!({"id":"writer","tools":[]}))
        .unwrap();
    let ids = |a: &Value| {
        array(&c.tools("owner", false, a["id"].as_str().unwrap()).unwrap())
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&a).len(), agent_tools::NAMES.len() + DAILY.len() + 1);
    assert!(
        agent_tools::NAMES
            .iter()
            .all(|name| ids(&a).contains(&name.to_string()))
    );
    assert!(call(&c, &a, "get", json!({"agent_id":"another"}), "1").is_err());
    let change = json!({"patch":{"description":"edit"},"expected_revision":a["revision"]});
    assert!(call(&c, &a, "update", change, "2").is_err());
    let path = c.agent_path("writer").unwrap();
    let configured = json!({
        "id":"writer", "owner":"owner", "template":{"id":"creator"}, "system_prompt":"base",
        "tools":[{"toolset":"third-party.example"},"agents.update"],
        "grants":{"operations":["agents.update","settings.update"]}
    });
    fs::write(&path, configured.to_string()).unwrap();
    let saved = c.reload_agent("writer", &path).unwrap();
    assert_eq!(saved["instructions"], json!({"owner":"base","self":""}));
    for field in ["id", "owner", "template", "tools", "grants"] {
        assert_eq!(saved[field], configured[field]);
    }
    assert_eq!(
        saved["self_management"],
        json!({"enabled":false,"fields":[]})
    );
    assert_eq!(ids(&saved), ids(&a));
    assert_eq!(c.reload_agent("writer", &path).unwrap(), saved);
    let explicit = c
        .patch_agent(
            "owner",
            false,
            "writer",
            json!({"self_management":{"enabled":true,"fields":["instructions.self"]}}),
        )
        .unwrap();
    assert_eq!(self_fields(&explicit), ["instructions.self"]);
}

#[test]
fn self_writes_are_atomic_replayable_and_restore_under_current_grants() {
    let (_home, c) = fixture();
    let a=c.create_agent("owner",true,json!({"id":"helper","system_prompt":"policy","description":"before",
        "self_management":{"enabled":true,"fields":["instructions.self","description","tools","model","inference"]},"grants":{"models":["basic"]}})).unwrap();
    let rev = &a["revision"];
    let change = json!({"description":"after","instructions":{"self":"method"},"model":"basic","inference":{"max_tokens":32}});
    assert_eq!(
        c.proposed_self(&a, &change).unwrap()["system_prompt"],
        "policy\n\nmethod"
    );
    for invalid in [
        json!({"instructions":{"owner":"replace"}}),
        json!({"instructions":null}),
        json!({"grants":{}}),
        json!({"tools":["plugins.install"]}),
        json!({"model":"other"}),
        json!({"inference":{"top_p":2}}),
        json!({"self_management":{"enabled":true}}),
        json!({"name":"ungranted"}),
        json!({"system_prompt":"replace"}),
    ] {
        let mut bad = change.clone();
        merge(&mut bad, &invalid);
        assert!(
            call(
                &c,
                &a,
                "update",
                json!({"patch":bad,"expected_revision":rev}),
                "bad"
            )
            .is_err()
        );
    }
    assert_eq!(a, c.get_agent("owner", false, "helper").unwrap());
    let args = json!({"patch":change,"expected_revision":rev,"reason":"tested"});
    let ok = call(&c, &a, "update", args.clone(), "edit").unwrap();
    assert_eq!(ok["effective"]["instructions.self"], "next_run_or_refresh");
    assert_eq!(call(&c, &a, "update", args.clone(), "edit").unwrap(), ok);
    assert!(
        call(
            &c,
            &a,
            "update",
            json!({"patch":{"description":"x"},"expected_revision":rev}),
            "edit"
        )
        .is_err()
    );
    assert!(call(&c, &a, "update", args, "late").is_err());
    let view = call(&c, &a, "get", json!({}), "read").unwrap();
    assert_eq!(view["run_revision"], *rev);
    assert_eq!(view["revision"], ok["revision"]);
    assert_eq!(view["inference"]["max_tokens"], 32);
    let latest = call(&c, &a, "history", json!({"limit":1}), "log").unwrap();
    assert_eq!(latest["items"][0]["reason"], "tested");
    assert_eq!(
        call(
            &c,
            &a,
            "history",
            json!({"cursor":latest["next_cursor"]}),
            "log"
        )
        .unwrap()["items"][0]["revision"],
        *rev
    );
    let update = c
        .patch_agent(
            "owner",
            true,
            "helper",
            json!({"instructions":{"owner":"new policy"},
        "self_management":{"enabled":true,"fields":["description"]}}),
        )
        .unwrap();
    let restored = call(
        &c,
        &a,
        "restore",
        json!({"revision":rev,"expected_revision":update["revision"]}),
        "restore",
    )
    .unwrap();
    let saved = c.get_agent("owner", false, "helper").unwrap();
    assert_eq!(saved["revision"], restored["revision"]);
    assert_ne!(saved["revision"], *rev);
    assert_eq!(saved["description"], "before");
    assert_eq!(saved["system_prompt"], "new policy\n\nmethod");
    let disabled = c
        .patch_agent(
            "owner",
            false,
            "helper",
            json!({"self_management":{"enabled":false},"instructions":{"owner":null}}),
        )
        .unwrap();
    assert!(disabled["instructions"]["owner"].is_null());
    assert!(
        call(
            &c,
            &a,
            "update",
            json!({"expected_revision":disabled["revision"],"patch":{"description":"x"}}),
            "after"
        )
        .is_err()
    );
}

#[test]
fn concurrent_sessions_cannot_overwrite_each_other() {
    let (_home, c) = fixture();
    let a = c
        .create_agent(
            "owner",
            false,
            json!({"id":"shared","self_management":{"enabled":true}}),
        )
        .unwrap();
    let results = std::thread::scope(|s| {
        let write = |v: &str| {
            call(
                &c,
                &a,
                "update",
                json!({"patch":{"description":v},"expected_revision":a["revision"]}),
                v,
            )
        };
        let t = s.spawn(move || write("one"));
        [write("two"), t.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|v| v.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert!(
        results
            .into_iter()
            .find_map(Result::err)
            .unwrap()
            .contains("conflict")
    );
    let saved = c.get_agent("owner", false, "shared").unwrap();
    assert_eq!(
        saved,
        c.reload_agent("shared", &c.agent_path("shared").unwrap())
            .unwrap()
    );
}

fn remote(c: &Catalog, entry: &Value, action: &str, args: Value) -> R<Value> {
    let db = c.db()?;
    let tx = db.unchecked_transaction().map_err(err)?;
    let result = c.remote_action(&tx, entry, action, &args, Some("manager"), "req", false)?;
    tx.commit().map_err(err)?;
    Ok(result)
}

#[test]
fn remote_scope_controls_reads_changes_and_history() {
    let (_home, c) = fixture();
    for (key, owner) in [("manager", "owner"), ("unseen", "other")] {
        c.create_agent(owner, false, json!({"id":key})).unwrap();
    }
    let mut grant = json!({"owner":"owner","agents":["manager","unseen"],"fields":["description","instructions.owner","model"],"models":["basic"],"read_fields":["name"]});
    let create = |mut spec: Value| {
        spec["name"] = "new".into();
        remote(
            &c,
            &grant,
            "agent.create",
            json!({"new_id":"test-new","desired":spec}),
        )
    };
    assert!(create(json!({"grants":{"operations":["plugins.install"]}})).is_err());
    assert!(create(json!({"model":{"default":"basic","fallbacks":["other"]}})).is_err());
    let new = create(json!({"instructions":{"owner":"policy"},"description":"sensitive"})).unwrap();
    grant["agents"]
        .as_array_mut()
        .unwrap()
        .push(new["id"].clone());
    let target = json!({"target":new["id"]});
    let op = |action, args| remote(&c, &grant, action, args);
    assert_eq!(
        op("agent.list", json!({})).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(
        !op("agent.list", json!({}))
            .unwrap()
            .to_string()
            .contains("sensitive")
    );
    assert!(op("agent.read", json!({"target":"unseen"})).is_err());
    assert!(
        op(
            "agent.update",
            json!({"target":"manager","desired":{"description":"x"}})
        )
        .is_err()
    );
    let preview = op("agent.read", target.clone()).unwrap();
    assert_eq!(preview, new);
    let changed=op("agent.update",json!({"target":new["id"],"desired":{"description":"v2"},"expected_revision":new["revision"]})).unwrap();
    assert!(op("agent.update",json!({"target":new["id"],"desired":{"name":"bad"},"expected_revision":changed["revision"]})).is_err());
    let restored=op("agent.restore",json!({"target":new["id"],"revision":new["revision"],"expected_revision":changed["revision"]})).unwrap();
    assert_ne!(restored["revision"], new["revision"]);
    assert_eq!(
        array(&op("agent.history", target.clone()).unwrap()["items"]).count(),
        3
    );
    op(
        "agent.delete",
        json!({"target":new["id"],"expected_revision":restored["revision"]}),
    )
    .unwrap();
    c.reload().unwrap();
    assert!(op("agent.read", target).is_err());
}

#[test]
fn remote_plugin_install_enable_and_agent_binding_are_separate() {
    let (_home, c) = fixture();
    let a=c.create_agent("owner",true,json!({"id":"worker","tools":[],"grants":{"tools":["extract.code"]},"self_management":{"enabled":true,"fields":["tools"]}})).unwrap();
    let source = json!({"package":"extract","version":"1","code":"return function(loom) loom.register_tool({id='code',handler=function() return 'E421' end}) end"});
    let entry = json!({"owner":"owner","packages":["extract"],"plugins":["extract"],"fields":["enabled","settings"],"sources":{"approved":source}});
    let op = |action, args| remote(&c, &entry, action, args);
    let install = |s| {
        op(
            "runtime.install_plugin",
            json!({"desired":{"package":"extract","version":"1","source":s}}),
        )
    };
    assert!(install("untrusted").is_err());
    let installed = install("approved").unwrap();
    assert_eq!(installed["instance"]["enabled"], false);
    let get = || op("runtime.plugin", json!({"target":"extract"})).unwrap();
    let update = |revision: &Value, patch: Value| {
        op(
            "runtime.update_plugin",
            json!({"target":"extract","desired":patch,"expected_revision":revision}),
        )
    };
    let enabled = update(&get()["revision"], json!({"enabled":true})).unwrap();
    let bound =
        || array(&c.tools("owner", false, "worker").unwrap()).any(|t| t["id"] == "extract.code");
    assert!(!bound());
    let patch = json!({"tools":["extract.code"]});
    call(
        &c,
        &a,
        "update",
        json!({"expected_revision":a["revision"],"patch":patch}),
        "bind",
    )
    .unwrap();
    assert!(bound());
    let edited = update(&enabled["revision"], json!({"settings":{"format":"text"}})).unwrap();
    assert_eq!(edited, get());
    assert!(update(&enabled["revision"], json!({"settings":{"format":"old"}})).is_err());
    update(&edited["revision"], json!({"enabled":false})).unwrap();
    assert!(!bound());
}
