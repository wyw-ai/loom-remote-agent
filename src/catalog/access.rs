//! Account inventory ≠ permission. Only the server can mint a Run overlay.
use super::*;

pub(super) const NAMES: [&str; 3] = [
    "discover_capabilities",
    "select_capabilities",
    "request_access",
];

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Policy {
    personal_workspace: Option<String>,
    discover: Vec<Value>,
}

pub(super) fn policies() -> R<BTreeMap<String, Policy>> {
    let Some(raw) = std::env::var_os("LOOM_AGENT_DEFAULTS_JSON") else {
        return Ok(BTreeMap::new());
    };
    let owners: BTreeMap<String, Policy> =
        serde_json::from_str(raw.to_str().ok_or("invalid Agent defaults encoding")?)
            .map_err(|_| "invalid LOOM_AGENT_DEFAULTS_JSON")?;
    for (owner, policy) in &owners {
        if owner.trim().is_empty()
            || policy
                .personal_workspace
                .as_ref()
                .is_some_and(|v| v.trim().is_empty())
        {
            return Err("invalid: empty Agent defaults key".into());
        }
        oi_workspace::validate_choices(&json!(policy.discover))?;
    }
    Ok(owners)
}

pub(super) fn descriptor(name: &str) -> Value {
    let mut schema = json!({"type":"object","additionalProperties":false,"required":["ref","actions"],
        "properties":{"ref":{"type":"string","minLength":1},"actions":{"type":"array","uniqueItems":true,"minItems":1,"maxItems":16,"items":{"type":"string","minLength":1}}}});
    let description = match name {
        "discover_capabilities" => {
            schema = json!({"type":"object","additionalProperties":false,"properties":{"query":{"type":"string","maxLength":160}}});
            "Find hosts, apps and workspaces by name or action when a task needs another device. active = usable now, available = select_capabilities, requestable = request_access. Never infer a missing device from currently loaded tools."
        }
        "select_capabilities" => {
            "Activate already allowed actions for this Run only. Copy ref and action IDs from discover_capabilities. Call alone. Next turn can use the returned target."
        }
        _ => {
            schema["properties"]["new_file"] = json!({"type":"string","minLength":1,"maxLength":200,"description":"For a new file, supply only its exact filename under the destination root. Request write_file alone, then use mode=create."});
            schema["properties"]["reason"] = json!({"type":"string","minLength":1,"maxLength":420});
            schema["required"] = json!(["ref", "actions", "reason"]);
            "Request the minimum missing actions for this Run. Use the discovered ref and action IDs. Explain the intended operation and destination to the user. Call alone, wait for approval. After approval use the returned target. Respect denial."
        }
    };
    json!({"id":name,"description":description,"input_schema":schema,"direct":true,"source":"builtin","requires_approval":false,"revision":"1"})
}

fn contains(choices: &Value, key: &Value, id: &Value) -> bool {
    array(choices).any(|r| {
        r["ref"] == *key
            && r.get("actions")
                .is_none_or(|actions| array(actions).any(|v| v == id))
    })
}

fn private_workspace(row: &Value) -> bool {
    row["kind"] == "workspace"
        && row["management"] != true
        && row["directory_policy"]["mode"] == "per_subject"
        && row["directory_policy"]["subject_kind"] == "agent"
}

fn leaf(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && path.trim() == path
        && !path.ends_with('.')
        && !path.contains(['/', '\\', ':'])
        && !path.chars().any(char::is_control)
}

fn standard(a: &Value) -> bool {
    a["template"]["source"] == "loom"
        && a["template"]["id"] == "standard"
        && array(&a["tools"]).any(|t| t["toolset"] == "loom.daily")
}

struct Inventory {
    rows: Vec<Value>,
    // Server-only identity. Descriptions, credentials and tool bindings are never returned.
    identities: BTreeMap<(String, String), Value>,
}

impl Catalog {
    pub(super) fn access_enabled(&self, a: &Value) -> bool {
        standard(a)
            && (self
                .first_use
                .contains_key(a["owner"].as_str().unwrap_or(""))
                || (self.workspace_enabled()
                    && self.all("plugin").is_ok_and(|v| {
                        v.iter()
                            .any(|p| p["enabled"] == true && p["package"] == "internal-tools")
                    })))
    }

    pub(super) fn apply_first_use(&self, a: &mut Value) -> R<()> {
        if !standard(a)
            || a.get("default_selection").is_some()
            || a.get("allowed_selection").is_some()
            || !self.workspace_enabled()
        {
            return Ok(());
        }
        let configured = self
            .first_use
            .get(string(a, "owner")?)
            .and_then(|p| p.personal_workspace.as_deref());
        let rows = self.capability_rows(a, configured.is_some())?;
        if configured.is_some() {
            // A missing or misconfigured personal workspace must not unlock arbitrary
            // shared projects via a site's legacy automatic admission policy.
            a["allowed_selection"] = json!([]);
        }
        let mut candidates = array(&rows)
            .filter(|r| private_workspace(r) && configured.is_none_or(|key| r["ref"] == key));
        let Some(row) = candidates.next() else {
            return Ok(());
        };
        if candidates.next().is_some() {
            return Ok(());
        }
        let actions: Vec<_> = array(&row["actions"])
            .filter(|t| {
                matches!(
                    t["name"].as_str(),
                    Some(
                        "list_directory"
                            | "find_files"
                            | "search_content"
                            | "read_file"
                            | "write_file"
                            | "edit_file"
                            | "view_image"
                            | "read_skill"
                            | "list_skills"
                    )
                )
            })
            .map(|t| t["id"].clone())
            .collect();
        if actions.is_empty() {
            return Ok(());
        }
        let personal = json!([{"ref":row["ref"],"actions":actions}]);
        a["allowed_selection"] = personal.clone();
        a["default_selection"] = personal;
        Ok(())
    }

    fn inventory(&self, run: &Value) -> R<Inventory> {
        let owner = string(run, "owner")?;
        let mut a = self.get_agent(owner, false, string(run, "agent_id")?)?;
        if !self.access_enabled(&a) {
            return Err("forbidden: discovery unavailable".into());
        }
        self.apply_run_access(&mut a, run)?;
        let available = self.allowed_before_install(&a)?;
        let policy = self
            .first_use
            .get(owner)
            .map(|p| json!(p.discover))
            .unwrap_or_else(|| json!([]));
        let members = self.capability_members(&a, OiScope::AllInstances)?;
        let mut identities = BTreeMap::new();
        let mut visible = Vec::new();
        for t in members.iter().filter(|t| t["source"] == "oi") {
            let b = &t["binding"];
            let key = &t["capability_ref"];
            let member = &b["member"];
            if b["manager"] == true
                || b["host_manager"] == true
                || b["source"]["app"] == "code-mode"
            {
                continue;
            }
            // The catalog has already checked the paired account subject. Arbitrary shared
            // projects on the same OIS are never discoverable on that basis alone.
            let enrolled = b["device_app"]["subject"].is_object()
                || b["managed"].get("enrollment_subject").is_some()
                || b["device_app"]["subject"].is_string();
            let listed = array(&policy).any(|p| p["ref"] == *key);
            if !contains(&available, key, member)
                && !contains(&policy, key, member)
                && (!enrolled || listed)
            {
                continue;
            }
            let identity = json!([
                t["id"],
                t["revision"],
                t["settings_revision"],
                t["agent_config_revision"],
                t["target"]
            ]);
            identities.insert(
                (
                    string(t, "capability_ref")?.into(),
                    string(b, "member")?.into(),
                ),
                identity,
            );
            visible.push(t.clone());
        }
        let mut rows = Vec::new();
        for row in array(&Self::rows_from_members(&a, true, &visible)?) {
            let mut item = json!({"ref":row["ref"],"kind":row["kind"],"name":row["name"],"host":row["host"],"host_name":row["host_name"],
                "os":row["host_os"],"target":row["target"],"app":row["app"],"personal":private_workspace(row)});
            let mut actions = vec![];
            for act in array(&row["actions"]) {
                let mut action = act.clone();
                let key = &row["ref"];
                let id = &action["id"];
                let active = identities
                    .get(&(
                        string(row, "ref")?.to_owned(),
                        string(act, "id")?.to_owned(),
                    ))
                    .is_some_and(|v| {
                        array(&run["oi_bindings"])
                            .any(|pin| pin["id"] == v[0] && pin["revision"] == v[1])
                    });
                action["status"] = json!(if !contains(&available, key, id) {
                    "requestable"
                } else if active {
                    "active"
                } else {
                    "available"
                });
                actions.push(action);
            }
            item["actions"] = json!(actions);
            rows.push(item);
        }
        Ok(Inventory { rows, identities })
    }

    pub(crate) fn discover_capabilities(&self, run: &Value, query: &str) -> R<Value> {
        let query = query.trim().to_lowercase();
        let rows: Vec<_> = self
            .inventory(run)?
            .rows
            .into_iter()
            .filter(|r| {
                let text = r.to_string().to_lowercase();
                query.split_whitespace().all(|term| text.contains(term))
            })
            .collect();
        Ok(json!({"items":rows}))
    }

    pub(crate) fn describe_hosts(&self, run: &Value, directory: &mut [Value]) {
        let Some(tool) = directory
            .iter_mut()
            .find(|t| t["source"] == "builtin" && t["id"] == "discover_capabilities")
        else {
            return;
        };
        let Ok(inventory) = self.inventory(run) else {
            return;
        };
        let mut hosts = BTreeSet::new();
        for row in inventory.rows {
            let host = row["host_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(row["host"].as_str())
                .unwrap_or_default();
            if !host.is_empty() {
                hosts.insert((
                    host.chars().take(64).collect::<String>(),
                    row["os"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(20)
                        .collect::<String>(),
                ));
            }
        }
        if !hosts.is_empty() {
            let count = hosts.len();
            let labels = hosts.into_iter().take(12).collect::<Vec<_>>();
            tool["description"] = json!(format!(
                "{} Discoverable hosts ({count}, labels/OS only, not grants): {}",
                string(tool, "description").unwrap_or(""),
                json!(labels)
            ));
        }
    }

    pub(super) fn apply_run_access(&self, agent: &mut Value, run: &Value) -> R<()> {
        let access = &run["capability_access"];
        if !access.is_object() {
            return Ok(());
        }
        if run["agent_id"] != agent["id"]
            || run["owner"] != agent["owner"]
            || access["run_id"] != run["id"]
            || !run["id"].is_string()
            || access["agent_revision"] != agent["revision"]
            || access["policy"] != self.policy_id(string(agent, "owner")?)
        {
            return Err("forbidden: temporary access expired after scope change".into());
        }
        let mut allowed = self.allowed_before_install(agent)?;
        for choice in array(&access["grants"]) {
            for action in array(&choice["actions"]) {
                install::extend(
                    &mut allowed,
                    string(choice, "ref")?,
                    action.as_str().ok_or("invalid approved action")?,
                )?;
            }
        }
        agent["allowed_selection"] = allowed;
        Ok(())
    }

    fn policy_id(&self, owner: &str) -> String {
        sha(&self
            .first_use
            .get(owner)
            .map(|p| json!(p.discover))
            .unwrap_or(Value::Null))
    }

    pub(crate) fn effective_session(run: &Value, session: &Value) -> R<Value> {
        let access = &run["capability_access"];
        let mut scoped = session.clone();
        if access.is_object() {
            if session["id"] != run["session_id"]
                || session["agent_id"] != run["agent_id"]
                || access["base"] != session["selection"]
                || access["version"] != session["_selection_version"]
            {
                return Err("forbidden: Session scope changed".into());
            }
            scoped["selection"] = run["selection"].clone();
        }
        Ok(scoped)
    }

    // Run-only grants never get a local executor shortcut. This also applies
    // to the member callback of a Code Mode program.
    pub(crate) fn temporary_member(run: &Value, t: &Value) -> bool {
        t["source"] == "oi"
            && contains(
                &run["capability_access"]["grants"],
                &t["capability_ref"],
                &t["binding"]["member"],
            )
    }

    pub(crate) fn check_access_args(run: &Value, t: &Value, args: &Value) -> R<()> {
        if !Self::temporary_member(run, t) {
            return Ok(());
        }
        let access = &run["capability_access"];
        let instance = string(t, "capability_ref")?;
        let member = string(&t["binding"], "member")?;
        if access["bindings"][instance][member]
            != json!([
                t["id"],
                t["revision"],
                t["settings_revision"],
                t["agent_config_revision"],
                t["target"]
            ])
        {
            return Err("forbidden: approved binding changed".into());
        }
        if let Some(limit) = access["create_only"]
            .get(instance)
            .filter(|_| t["binding"]["source"]["action"] == "write_file")
        {
            let path = string(args, "path")?;
            if args["mode"] != "create"
                || args["create_parents"] == true
                || !leaf(path)
                || limit.as_str().is_some_and(|allowed| path != allowed)
            {
                return Err("forbidden: create only the approved file at the selected workspace root using mode=create".into());
            }
        }
        Ok(())
    }

    pub(crate) fn access_plan(
        &self,
        run: &Value,
        session: &Value,
        call: &Value,
    ) -> R<(Value, Value, Value)> {
        let owner = string(run, "owner")?;
        let mut agent = self.get_agent(owner, false, string(run, "agent_id")?)?;
        if session.get("_selection_version").is_some()
            || session["agent_id"] != run["agent_id"]
            || session["id"] != run["session_id"]
            || run["context_branch"].is_object()
            || call["entry"] != "direct"
            || call["batch_size"].as_u64().unwrap_or(1) > 1
        {
            return Err("forbidden: call alone in a Session following Agent defaults".into());
        }
        let mut scoped = Self::effective_session(run, session)?;
        if scoped["selection"] != run["selection"] {
            return Err("conflict: Session selection changed".into());
        }
        if !scoped["selection"].is_array() {
            scoped["selection"] = json!([])
        }
        let args = &call["arguments"];
        let key = string(args, "ref")?;
        let inv = self.inventory(run)?;
        let row = inv
            .rows
            .iter()
            .find(|r| r["ref"] == key)
            .ok_or("unknown or unavailable capability")?;
        let mut access = run["capability_access"].clone();
        if !access.is_object() {
            access = json!({"run_id":run["id"],"base":session["selection"],"version":session["_selection_version"],"agent_revision":agent["revision"],"policy":self.policy_id(owner),"grants":[]});
        }
        let mut names = vec![];
        let mut identities = vec![];
        let mut needs_approval = false;
        let mut create_only = false;
        let new_file = args.get("new_file");
        if new_file.is_some_and(|v| !v.as_str().is_some_and(leaf)) {
            return Err("expected a filename at the workspace root".into());
        }
        for op in array(&args["actions"]) {
            let mut found = array(&row["actions"]).filter(|a| a["id"] == *op || a["name"] == *op);
            let action = found
                .next()
                .ok_or("unavailable action on requested instance")?;
            if found.next().is_some() {
                return Err("ambiguous action; use the exact action ID".into());
            }
            let id = string(action, "id")?;
            if action["status"] == "requestable" {
                if call["tool_id"] != "request_access" {
                    return Err("forbidden: use request_access for missing permissions".into());
                }
                needs_approval = true;
                if row["kind"] == "workspace" && action["name"] == "write_file" {
                    create_only = true;
                    access["create_only"][key] = new_file.cloned().unwrap_or(json!(true));
                }
                access["bindings"][key][id] =
                    inv.identities[&(key.to_owned(), id.to_owned())].clone();
                install::extend(&mut access["grants"], key, id)?;
            }
            install::extend(&mut scoped["selection"], key, id)?;
            names.push(action["name"].clone());
            identities.push(inv.identities[&(key.to_owned(), id.to_owned())].clone());
        }
        if new_file.is_some() && (!create_only || names.len() != 1) {
            return Err("new_file requires one unapproved workspace write_file action".into());
        }
        if names.is_empty() {
            return Err("choose at least one action".into());
        }
        if needs_approval && string(args, "reason")?.trim().is_empty() {
            return Err("explain the purpose of access".into());
        }
        let review = json!({"scope":"run","host":row["host"],"host_name":row["host_name"],"target":row["target"],"name":row["name"],"ref":key,
            "actions":names,"reason":args["reason"],"create_only":create_only,"new_file":new_file,"needs_admin":needs_approval,"fingerprint":sha(&json!([identities,access,scoped["selection"],call["id"]]))});
        let mut scoped_run = run.clone();
        scoped_run["capability_access"] = access.clone();
        self.apply_run_access(&mut agent, &scoped_run)?;
        let previous = call["directory"].as_array().ok_or("missing directory")?;
        let (mut selection, mut receipt) =
            self.reselect_for_agent(&agent, run, &scoped, previous)?;
        if array(&receipt["blocked"]).next().is_some()
            || array(&receipt["removed_routes"]).next().is_some()
            || identities.iter().any(|v| {
                !array(&selection["oi_bindings"]).any(|pin| {
                    pin["id"] == v[0] && pin["revision"] == v[1] && pin["target"] == v[4]
                })
            })
        {
            return Err("conflict: requested route unavailable, refresh directory".into());
        }
        selection["capability_access"] = access;
        receipt["target"] = row["target"].clone();
        receipt["actions"] = json!(names);
        receipt["scope"] = json!("run");
        if create_only {
            receipt["create_only"] = true.into();
            receipt["new_file"] = json!(new_file);
        }
        receipt["status"] = json!("active");
        Ok((review, selection, receipt))
    }
}
