//! Freeze the selected OI surface at Run admission. Membership and authority can
//! shrink during a Run, but a refresh cannot add members or rename a live call.
use super::*;

impl Catalog {
    pub fn legacy_services(&self, owner: &str, agent_id: &str) -> R<Value> {
        let agent = match self.get_agent(owner, false, agent_id) {
            Ok(a) => a,
            Err(e) if e.starts_with("not found:") => return Ok(json!([])),
            Err(e) => return Err(e),
        };
        let mut sets = BTreeSet::new();
        // Keep explicitly configured bindings even when their Host is offline.
        // All calls will still be checked against the current Agent and OIS.
        for t in self.all("tool")? {
            if t["source"] != "oi"
                || t["binding"]["managed"].is_object()
                || t["binding"]["manager"] == true
            {
                continue;
            }
            let key = string(&t, "toolset")?;
            let name = string(&t, "id")?;
            let selected = array(&agent["tools"])
                .any(|b| b["toolset"] == key || b["tool"] == name || *b == name);
            let grants = &agent["grants"];
            if selected
                && (includes(&grants["toolsets"], key)
                    || includes(&grants["tools"], name)
                    || includes(&t["allowed_agents"], agent_id))
            {
                sets.insert(key.to_owned());
            }
        }
        Ok(json!(sets))
    }

    pub fn freeze_selection(&self, agent: &Value, session: &Value) -> R<Value> {
        let mut projects = selectors(session);
        let mut pins = Vec::new();
        let mut diagnostic = None;
        if !projects.is_empty() || session["services"].as_array().is_none_or(|s| !s.is_empty()) {
            let (tools, reason) = self.project_selection(agent, session, false)?;
            diagnostic = reason;
            for tool in array(&tools).filter(|t| t["source"] == "oi") {
                let workspace = &tool["binding"]["workspace"];
                if workspace.is_object() {
                    for project in &mut projects {
                        if project["instance"] == workspace["instance"]
                            && (project["workspace_ref"] == workspace["workspace_ref"]
                                || oi_workspace::matches_ref(
                                    &tool["binding"]["managed"],
                                    &project["workspace_ref"],
                                ))
                        {
                            *project = workspace.clone();
                        }
                    }
                }
                let mut pin = json!({"id":tool["id"], "revision":tool["revision"],
                    "model_name":tool["model_name"],"direct":tool["direct"],
                    "agent_config_revision":tool["agent_config_revision"]});
                if workspace.is_object() {
                    pin["workspace"] = workspace.clone();
                }
                if let Some(others) = tool.get("also_available_via") {
                    pin["also_available_via"] = others.clone();
                }
                pins.push(pin);
            }
        }
        let single = if projects.len() == 1 {
            projects[0].clone()
        } else {
            Value::Null
        };
        Ok(
            json!({"workspace":single,"workspaces":projects,"oi_bindings":pins,"workspace_diagnostic":diagnostic}),
        )
    }

    pub(super) fn restore_selection(
        &self,
        agent: &Value,
        pins: &[Value],
        diagnostic: Option<&str>,
    ) -> R<(Value, Option<String>)> {
        let scope = if pins.is_empty() {
            OiScope::Exclude
        } else {
            OiScope::ListWorkspaces
        };
        let mut tools = vec![];
        let mut pinned: BTreeMap<_, _> = pins
            .iter()
            .map(|pin| Ok((string(pin, "id")?, pin)))
            .collect::<R<_>>()?;
        for mut tool in self.selected_members(agent, scope)? {
            if tool["source"] == "oi" {
                let name = string(&tool, "id")?;
                let Some(pin) = pinned.get(name).copied() else {
                    continue;
                };
                if pin["revision"] != tool["revision"]
                    || pin["agent_config_revision"] != tool["agent_config_revision"]
                {
                    continue;
                }
                pinned.remove(name);
                tool["direct"] = pin["direct"].clone();
                tool["model_name"] = pin["model_name"].clone();
                if let Some(workspace) = pin.get("workspace") {
                    tool["binding"]["workspace"] = workspace.clone();
                }
                if let Some(others) = pin.get("also_available_via") {
                    tool["also_available_via"] = others.clone();
                }
            }
            tools.push(tool);
        }
        oi_workspace::check_names(&tools)?;
        let mut reasons: Vec<_> = diagnostic.map(str::to_owned).into_iter().collect();
        if !pinned.is_empty() {
            reasons.push(format!(
                "OI bindings changed or unavailable: {}",
                pinned.keys().copied().collect::<Vec<_>>().join(", ")
            ));
        }
        Ok((
            json!(tools),
            (!reasons.is_empty()).then(|| reasons.join("; ")),
        ))
    }
}
