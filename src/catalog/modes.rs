//! Agent defaults live at creation. Full access follows the authorized catalog
//! without copying its current contents into a persisted grant or a template.
use super::*;
use loom_core::db::TransactionBehavior;

pub(super) fn full(a: &Value) -> bool {
    a["capability_mode"] == "full"
}

const CHOICES: [&str; 4] = ["tools", "grants", "allowed_selection", "default_selection"];

pub(super) fn requested_mode(input: &Value, admin: bool, standard: bool) -> R<&'static str> {
    if input["spec"].get("capability_mode").is_some() {
        return Err("invalid: set capability_mode on the Agent, not inside spec".into());
    }
    let custom = CHOICES
        .iter()
        .any(|k| input.get(*k).is_some() || input["spec"].get(*k).is_some());
    match input.get("capability_mode") {
        None if !standard || custom => Ok("custom"),
        None => Ok("standard"),
        Some(v) if v == "standard" => Ok("standard"),
        Some(v) if v == "custom" => Ok("custom"),
        Some(v) if v == "full" && admin => Ok("full"),
        Some(v) if v == "full" => {
            Err("forbidden: only an administrator can grant full capabilities".into())
        }
        _ => Err("invalid: expected standard, custom or full capability_mode".into()),
    }
}

pub(super) const FULL_EDIT: &[&str] = &[
    "name",
    "avatar",
    "description",
    "instructions.self",
    "model",
    "inference",
    "tools",
    "default_selection",
    "extensions",
];
pub(super) fn default_edit_policy(mode: &str) -> Value {
    match mode {
        "standard" => json!({"enabled":true, "fields":["instructions.self"]}),
        "full" => json!({"enabled":true, "fields":FULL_EDIT}),
        _ => json!({"enabled":false,"fields":[]}),
    }
}

fn obsolete(v: &Value) -> bool {
    let id = v.as_str().or(v["toolset"].as_str()).or(v["tool"].as_str());
    matches!(
        id,
        Some(
            "loom.self"
                | "self.get"
                | "self.capabilities"
                | "self.history"
                | "self.update"
                | "self.restore"
                | "context.preview"
        )
    )
}

pub(super) fn validate(a: &Value) -> R<()> {
    if let Some(ids) = a.get("basic_tools_disabled") {
        if !ids.is_array()
            || array(ids).any(|v| {
                !v.as_str().is_some_and(|id| {
                    DAILY.contains(&id)
                        || agent_tools::NAMES.contains(&id)
                        || id == "set_wakeup"
                        || id == oi_docs::NAME
                })
            })
        {
            return Err("invalid: basic_tools_disabled expects basic tool IDs".into());
        }
    }
    if a.get("capability_mode")
        .is_some_and(|v| !matches!(v.as_str(), Some("full" | "standard" | "custom")))
    {
        return Err("invalid: expected standard, custom or full capability_mode".into());
    }
    if a.get("effective_default_selection").is_some()
        || a.get("effective_self_management").is_some()
    {
        return Err("invalid: effective capability fields are read-only".into());
    }
    if [
        &a["tools"],
        &a["grants"]["tools"],
        &a["grants"]["toolsets"],
        &a["grants"]["operations"],
    ]
    .into_iter()
    .any(|v| array(v).any(obsolete))
    {
        return Err("invalid: retired management binding; use the remote-agent actions".into());
    }
    Ok(())
}

// This transformer is run once on active resources. Immutable historical
// revisions remain available for audit, with obsolete bindings excluded on restore.
pub(super) fn remove_retired_bindings(a: &mut Value) {
    if let Some(tools) = a.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|b| !obsolete(b));
    }
    for key in ["tools", "toolsets", "operations"] {
        if let Some(entries) = a
            .get_mut("grants")
            .and_then(|g| g.get_mut(key))
            .and_then(Value::as_array_mut)
        {
            entries.retain(|b| !obsolete(b));
        }
    }
}

fn migrate(a: &mut Value, existing: bool) {
    // The prior API accepted unknown metadata. Only a new, operator-supplied
    // declaration (no prior DB entry) can intentionally request full mode.
    if existing || a.get("capability_mode").is_none() {
        a["capability_mode"] = "custom".into();
    }
    if let Some(m) = a.as_object_mut() {
        m.remove("effective_self_management");
        m.remove("effective_default_selection");
    }
    remove_retired_bindings(a);
}

impl Catalog {
    // Keep existing custom choices dormant while in full mode. A deliberate
    // reset to standard replaces them with this owner's current first-use policy.
    pub(super) fn patch_mode(&self, a: &mut Value, patch: &Value, admin: bool) -> R<()> {
        if let Some(mode) = patch.get("capability_mode") {
            if !admin && (mode == "full" || full(a)) && mode != &a["capability_mode"] {
                return Err("forbidden: only an administrator can grant full capabilities".into());
            }
            if mode == "standard" && a["capability_mode"] != "standard" {
                if CHOICES.iter().any(|k| patch.get(*k).is_some()) {
                    return Err("invalid: reset to standard separately from custom choices".into());
                }
                let object = a.as_object_mut().ok_or("invalid Agent")?;
                object.remove("allowed_selection");
                object.remove("default_selection");
                a["tools"] = standard_tools();
                a["grants"] = json!({});
                a["capability_mode"] = "standard".into();
                a["self_management"] = default_edit_policy("standard");
                self.apply_first_use(a)?;
            }
        } else if a["capability_mode"] == "standard"
            && CHOICES
                .iter()
                .any(|k| patch.get(*k).is_some_and(|v| v != &a[*k]))
        {
            a["capability_mode"] = "custom".into();
        }
        Ok(())
    }

    pub(crate) fn agent_details(&self, owner: &str, admin: bool, key: &str) -> R<Value> {
        let mut agent = self.get_agent(owner, admin, key)?;
        let effective = self.default_choices(&agent)?;
        if full(&agent)
            || effective != agent["default_selection"] && array(&effective).next().is_some()
        {
            agent["effective_default_selection"] = effective;
        }
        if full(&agent) {
            agent["effective_self_management"] = default_edit_policy("full");
        }
        Ok(agent)
    }
    /// Resolve startup tools from the Agent and current grants, never from a
    /// Session. Only full mode follows new publications without an explicit choice.
    pub(super) fn default_choices(&self, agent: &Value) -> R<Value> {
        let mut choices = agent
            .get("default_selection")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let grants = self.tool_overrides(agent)?;
        let auto = full(agent);
        if !auto
            && !grants.iter().any(|((key, _), state)| {
                state == "allow" && !matches!(key.as_str(), "admin" | "builtin")
            })
        {
            return Ok(choices);
        }
        let saved = &agent["default_selection"];
        if auto {
            choices = json!([]);
        }
        // Live, authorized members only. In full mode management surfaces and
        // shared workspaces still need an explicit Agent choice or grant.
        for row in array(&self.capability_rows(agent, false)?) {
            let key = string(row, "ref")?;
            if auto {
                let explicit = row["management"] == true
                    || matches!(
                        row["app"].as_str(),
                        Some("code-mode" | "remote-agent" | "oic")
                    )
                    || row["kind"] == "workspace" && !access::private_workspace(row);
                if !explicit {
                    choices.as_array_mut().unwrap().push(json!({"ref":key}));
                    continue;
                }
                if let Some(item) = array(saved).find(|s| s["ref"] == key) {
                    choices.as_array_mut().unwrap().push(item.clone());
                }
            }
            for op in array(&row["actions"]) {
                let action = string(op, "id")?;
                if grants
                    .get(&(key.to_owned(), action.to_owned()))
                    .is_some_and(|s| s == "allow")
                {
                    install::extend(&mut choices, key, action)?;
                }
            }
        }
        Ok(choices)
    }

    /// A database marker covers upgrades, restarts and the deletion of the
    /// last Agent. Never grant a role by Agent name or list position.
    pub(crate) fn initialize_assistant(&self, owner: &str) -> R<()> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        if tx.execute("INSERT INTO catalog_steps(step) VALUES('initial-assistant') ON CONFLICT DO NOTHING", []).map_err(err)? == 0 {
            return Ok(());
        }
        let known: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM catalog_current WHERE kind='agent' UNION ALL SELECT 1 FROM agent_retired UNION ALL SELECT 1 FROM catalog_diagnostics WHERE kind='agent')", [], |row| row.get(0)).map_err(err)?;
        // A host that set an explicit tool ceiling owns its lifecycle and
        // provisions its own Agent. Do not generate a full operator for it.
        if !known && !self.builtin_limits.contains_key(owner) {
            let agent = self.prepare_agent(
                owner,
                true,
                json!({"id":"assistant","name":"Loom","capability_mode":"full"}),
            )?;
            Self::save_agent_locked(
                &tx,
                "assistant",
                Some(""),
                &self.agent_path("assistant")?,
                agent,
                json!({"source":"initial-assistant","actor":owner}),
            )?;
        }
        tx.commit().map_err(err)
    }

    pub(super) fn migrate_capability_modes(&self) -> R<()> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS catalog_steps(step TEXT PRIMARY KEY)")
            .map_err(err)?;
        if tx
            .execute(
                "INSERT INTO catalog_steps(step) VALUES('capability-modes') ON CONFLICT DO NOTHING",
                [],
            )
            .map_err(err)?
            == 0
        {
            return Ok(());
        }
        let docs = tx.prepare("SELECT document FROM catalog_current JOIN catalog_versions USING(kind,id,rev) WHERE kind='agent'").map_err(err)?
            .query_map([], |r| r.get::<_,String>(0)).map_err(err)?
            .map(|row|serde_json::from_str::<Value>(&row.map_err(err)?).map_err(err))
            .collect::<R<Vec<_>>>()?;
        // File declarations and DB versions may differ. Transform each independently
        // so an operator's pending edit survives startup and invalid YAML stays intact.
        if !crate::database::shared() {
            for dir in store::dirs(&safe(&self.home, Path::new("agents"))?)? {
                let path = dir.join("agent.yaml");
                if !dir.is_dir() || !path.is_file() {
                    continue;
                }
                let file = safe(&self.home, path.strip_prefix(&*self.home).map_err(err)?)?;
                let Ok(mut doc) = serde_yaml::from_str::<Value>(&self.file(&file)?) else {
                    continue;
                };
                if !doc.is_object()
                    || doc["id"].as_str() != dir.file_name().and_then(|v| v.to_str())
                {
                    continue;
                }
                let before = doc.clone();
                let existing = docs.iter().any(|v| v["id"] == doc["id"]);
                migrate(&mut doc, existing);
                if before != doc {
                    store::write(&file, serde_yaml::to_string(&doc).map_err(err)?.as_bytes())?;
                }
            }
        }
        for original in docs {
            let mut data = original.clone();
            migrate(&mut data, true);
            if data != original {
                Self::apply_locked(
                    &tx,
                    "agent",
                    string(&original, "id")?,
                    Some(string(&original, "revision")?),
                    None,
                    || Ok(data),
                    json!({"source":"capability-modes"}),
                )?;
            }
        }
        tx.commit().map_err(err)
    }
}

pub(super) fn standard_tools() -> Value {
    json!([{"toolset":"loom.daily"},{"tool":"set_wakeup"}])
}
