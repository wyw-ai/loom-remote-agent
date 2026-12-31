//! Approve exact instance members from verified OIC proposals. Both the
//! built-in device tool and the ordinary OIC flow use the same selection.
use super::*;
use loom_core::db::Connection;

pub(super) fn extend(choices: &mut Value, key: &str, action: &str) -> R<()> {
    let rows = choices.as_array_mut().ok_or("invalid selection")?;
    if let Some(row) = rows.iter_mut().find(|v| v["ref"] == key) {
        if let Some(list) = row.get_mut("actions") {
            let members = list.as_array_mut().ok_or("invalid actions")?;
            if !members.iter().any(|v| v == action) {
                members.push(json!(action));
            }
        }
    } else {
        rows.push(json!({"ref":key,"actions":[action]}));
    }
    Ok(())
}

impl Catalog {
    // Freeze existing implicit access only when an operator or a delegated
    // install actually extends it. Never copy the admin candidate directory.
    pub(super) fn allowed_before_install(&self, agent: &Value) -> R<Value> {
        if !modes::full(agent)
            && let Some(choices) = agent.get("allowed_selection")
        {
            return Ok(choices.clone());
        }
        // Never persist a single tool decision as a grant for the entire instance.
        let members = self.capability_members(agent, OiScope::DeclaredInstances)?;
        let rows = Self::rows_from_members(agent, false, &members)?;
        Ok(Value::Array(
            array(&rows).map(|v| json!({"ref":v["ref"]})).collect(),
        ))
    }

    /// Operator approval is separate from the OIS publication. Validate the
    /// exact live application before granting just the reviewed actions.
    pub(crate) fn grant_device_application(
        &self,
        agent: &Value,
        instance: &str,
        host: &str,
        receipt: &Value,
    ) -> R<()> {
        let owner = string(agent, "owner")?;
        let agent_id = string(agent, "id")?;
        if receipt["host"] != host || receipt["channel"] != host || receipt["installed"] != true {
            return Err("conflict: unexpected device receipt".into());
        }
        let ([app], [pkg]) = (
            receipt["instances"]
                .as_array()
                .ok_or("missing instance")?
                .as_slice(),
            receipt["packages"]
                .as_array()
                .ok_or("missing package")?
                .as_slice(),
        ) else {
            return Err("conflict: expected a single device application".into());
        };
        let review = json!({
            "instance":instance,"channel":host,"host":host,"instance_ref":app["exports"]["instance_ref"],
            "packages":[{"publisher":string(&pkg["registry"],"publisher")?}],
            "instances":[{"name":string(app,"instance_id")?, "package":string(pkg,"name")?, "exports":app["exports"]}]
        });
        let mut updated = agent.clone();
        self.admit_members(&mut updated, &review, true, None)?;
        self.patch_agent(owner,true,agent_id,json!({
            "expected_revision":agent["revision"], "allowed_selection":updated["allowed_selection"]
        }))?;
        Ok(())
    }

    // UI and Run grants must validate exactly the same published members.
    fn admit_members(
        &self,
        a: &mut Value,
        review: &Value,
        device: bool,
        mut selected: Option<&mut Value>,
    ) -> R<BTreeSet<String>> {
        let instance = string(review, "instance")?;
        let settings = self.get("settings", instance)?;
        let subject = if device {
            Some(self.device_connection_subject(string(a, "owner")?, string(a, "id")?, instance)?)
        } else {
            None
        };
        let mut added = BTreeSet::new();
        let decisions = self.tool_overrides(a)?;
        a["allowed_selection"] = self.allowed_before_install(a)?;
        for app in array(&review["instances"]).filter(|app| app["exports"].is_object()) {
            let app_name = string(app, "name")?;
            let exports = &app["exports"];
            let reference = id(string(exports, "instance_ref")?)?;
            let set = resources::scoped(instance, reference);
            let members = exports["actions"]
                .as_array()
                .filter(|v| !v.is_empty())
                .ok_or("invalid: missing instance members")?;
            for member in members {
                let action = id(member.as_str().ok_or("invalid action")?)?;
                let key = format!("{set}.{action}");
                let t = self.get("tool", &key)?;
                let b = &t["binding"];
                if t["source"] != "oi"
                    || t["instance"] != instance
                    || t["toolset"] != set
                    || b["instance_ref"] != reference
                    || b["managed"].is_object()
                    || b["manager"] == true
                    || b["host_manager"] == true
                    || b["source"]["channel"] != review["channel"]
                    || b["source"]["app"] != app_name
                    || b["source"]["action"] != action
                    || b["member"] != action
                    || b["host"] != review["host"]
                    || !self.source_enabled(&t)?
                    || !added.insert(key.clone())
                {
                    return Err(format!(
                        "conflict: {key} is not bound to the approved instance"
                    ));
                }
                if let Some(subject) = &subject
                    && (b["device_app"]["subject"] != *subject
                        || reference != review["instance_ref"]
                        || b["device_app"]["package"] != app["package"]
                        || b["device_app"]["publisher"] != review["packages"][0]["publisher"])
                {
                    return Err("forbidden: device scope changed".into());
                }
                let cap = oi_workspace::capability_ref(&t, &settings)?;
                if decisions
                    .get(&(cap.clone(), action.to_owned()))
                    .is_some_and(|s| s != "allow")
                {
                    return Err(format!(
                        "forbidden: {action} is not allowed; installation cannot change this decision"
                    ));
                }
                extend(&mut a["allowed_selection"], &cap, action)?;
                if let Some(choices) = selected.as_deref_mut() {
                    extend(choices, &cap, action)?;
                }
            }
        }
        if added.is_empty() {
            return Err("invalid: empty install selection".into());
        }
        Ok(added)
    }

    pub(crate) fn install_review(&self, run: &Value, plan: &Value) -> R<Value> {
        let agent = self.get_agent(string(run, "owner")?, false, string(run, "agent_id")?)?;
        let instance = string(plan, "instance")?;
        let settings = self.get("settings", instance)?;
        let mut review = plan.clone();
        let mut names = Vec::new();
        let mut needs_admin = false;
        let decisions = self.tool_overrides(&agent)?;
        for app in array(&plan["instances"]).filter(|app| app["exports"].is_object()) {
            let name = id(string(app, "name")?)?;
            let exports = &app["exports"];
            let key = id(string(exports, "instance_ref")?)?;
            for member in array(&exports["actions"]) {
                let op = id(member.as_str().ok_or("invalid action")?)?;
                names.push(oi_workspace::app_action_name(
                    app["package"].as_str().unwrap_or(name),
                    op,
                )?);
                let candidate = json!({"instance":instance,"binding":{"host":plan["host"],
                    "instance_ref":key,"member":op,"source":{"app":name,"channel":plan["channel"]}}});
                let cap = oi_workspace::capability_ref(&candidate, &settings)?;
                match decisions.get(&(cap, op.to_owned())).map(String::as_str) {
                    Some("allow") => {}
                    Some(status) => {
                        return Err(format!(
                            "forbidden: tool permission for {op} is {status}; installation cannot change this decision"
                        ));
                    }
                    None => {
                        needs_admin |= !modes::full(&agent)
                            && !oi_workspace::contains_member(
                                &agent["allowed_selection"],
                                &candidate,
                                &settings,
                            )?;
                    }
                }
            }
        }
        review["tool_names"] = json!(names);
        review["agent_id"] = agent["id"].clone();
        review["agent_revision"] = agent["revision"].clone();
        review["session_id"] = run["session_id"].clone();
        review["needs_admin"] = json!(needs_admin);
        Ok(review)
    }

    fn admitted_install(
        &self,
        owner: &str,
        session: &Value,
        review: &Value,
        device: bool,
    ) -> R<(Value, Value, Vec<String>)> {
        let agent_id = string(review, "agent_id")?;
        let mut a = self.get_agent(owner, false, agent_id)?;
        if session["id"] != review["session_id"]
            || session["agent_id"] != agent_id
            || a["revision"] != review["agent_revision"]
        {
            return Err("conflict: Agent scope changed; confirm the plan again".into());
        }
        if !device {
            let settings = self.get("settings", string(review, "instance")?)?;
            if !array(&session["selection"]).any(|i| {
                i["ref"].is_string()
                    && i["ref"] == review["management_ref"]
                    && i.get("actions")
                        .is_none_or(|ops| includes(ops, "install_app"))
            }) {
                return Err("forbidden: device management no longer selected".into());
            }
            if self.install_review(
                &json!({"owner":owner,"agent_id":agent_id,"session_id":session["id"]}),
                review,
            )? != *review
                || oi_workspace::binding_revision(&settings) != review["settings_revision"]
            {
                return Err("conflict: installation scope changed".into());
            }
        }
        let fixed = Self::fixed_access(&Value::Null, session);
        if device && fixed {
            return Err("fixed Session: install from a Session following Agent defaults".into());
        }
        let old = a.clone();
        let mut selected = session["selection"].clone();
        let added = self.admit_members(&mut a, review, device, Some(&mut selected))?;
        self.validate_agent(&a, Some(&old))?;
        let resolved = self.prepare_selection(&a, Some(session), &json!({"selection":selected}))?;
        let visible = self.project_selection(&a, &resolved, false)?.0;
        if added
            .iter()
            .any(|key| !array(&visible).any(|t| t["id"] == *key))
        {
            return Err("forbidden: publication outside the current effective scope".into());
        }
        let mut next = session.clone();
        next["selection"] = resolved["selection"].clone();
        Ok((a, next, added.into_iter().collect()))
    }

    pub(crate) fn save_install_agent(&self, db: &Connection, a: &Value, review: &Value) -> R<()> {
        let agent_id = string(a, "id")?;
        if self.get_agent(string(a, "owner")?, false, agent_id)? != *a {
            Self::save_agent_locked(
                db,
                agent_id,
                Some(string(review, "agent_revision")?),
                &self.agent_path(agent_id)?,
                a.clone(),
                json!({"source":"install","session_id":review["session_id"]}),
            )?;
        }
        Ok(())
    }

    pub(crate) fn admit_install(
        &self,
        db: &Connection,
        owner: &str,
        session: &mut Value,
        review: &Value,
    ) -> R<Value> {
        let (agent, next, added) = self.admitted_install(owner, session, review, false)?;
        self.save_install_agent(db, &agent, review)?;
        if Self::fixed_access(&Value::Null, session) && next["selection"] != session["selection"] {
            return Ok(json!({"state":"not_selected","members":added,
                "next":"Installed for this Agent. This Session has a fixed selection. Select the new actions manually before using them."}));
        }
        *session = next;
        Ok(json!({"state":"selected","members":added,"next":"refresh_context"}))
    }

    pub(crate) fn preview_device_install(
        &self,
        run: &Value,
        session: &Value,
        review: &Value,
        directory: &[Value],
    ) -> R<(Value, Value, Value, Value)> {
        let (agent, next, _) =
            self.admitted_install(string(run, "owner")?, session, review, true)?;
        let (selection, refresh) = self.reselect_for_agent(&agent, run, &next, directory)?;
        let selected = self
            .restore_selection(
                &agent,
                selection["oi_bindings"].as_array().ok_or("missing pins")?,
                None,
            )?
            .0;
        Ok((agent, selection, refresh, selected))
    }
}
