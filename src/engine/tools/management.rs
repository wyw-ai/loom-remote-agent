//! Local calls never traverse OIS or accept a caller identity from model arguments.
use super::*;
use crate::catalog::Catalog;
mod events;
#[cfg(test)]
mod tests;

fn catalog<T>(v: crate::catalog::R<T>) -> Result<T> {
    v.map_err(anyhow::Error::msg)
}
fn granted(a: &Value) -> bool {
    a["capability_mode"] == "full"
}

// These operations commit their ToolCall and the state change together.
pub(super) fn atomic_matter(id: &str, args: &Value) -> bool {
    match id {
        "remote_agent.inspect" => args["resource"] == "matter" && args["view"] == "inbox",
        "remote_agent.dispatch" => matches!(
            args["operation"].as_str(),
            Some("start_matter" | "forward_to_matter" | "resume_matter")
        ),
        "remote_agent.control" => matches!(
            args["operation"].as_str(),
            Some("set_matter_model" | "pull_messages" | "set_matter_status" | "arrange" | "review")
        ),
        _ => false,
    }
}

pub(super) async fn invoke(app: &App, w: &Work, dir: &Value, call: &Value) -> Result<Value> {
    let run = &w.run;
    let owner = s(run, "owner")?;
    let aid = s(run, "agent_id")?;
    let sid = s(run, "session_id")?;
    let cid = s(call, "id")?;
    let action = s(call, "tool_id")?
        .strip_prefix("remote_agent.")
        .context("unknown management action")?;
    let cat = &app.catalog;
    let args = &call["arguments"];
    let atomic = atomic_matter(s(call, "tool_id")?, args);
    if atomic
        || (action == "inspect" && args["resource"] == "matter")
        || (action == "track" && args.get("matter_id").is_some())
    {
        if run["agent_snapshot"]["work_mode"] != "matter" {
            bail!("Matter operations require an active Matter-mode Run")
        }
        if atomic {
            return Ok(app.db.matter_tool(w, cid, app.cfg.max_rounds)?);
        }
        if action == "inspect" && args["view"] == "initiative" {
            return Ok(app.db.inspect_initiative(run)?);
        }
        // A personal review can already see these IDs. Resolve them against
        // the same live, bounded projection, never against raw Matter rows.
        // inspect_initiative checks the host wakeup and current binding.
        if action == "inspect"
            && args["view"] == "get"
            && args["matter_id"].is_string()
            && run["input"]["type"] == "matter.review"
        {
            let view = app.db.inspect_initiative(run)?;
            if let Some(item) = view["overview"]["work"].as_array().and_then(|items| {
                items
                    .iter()
                    .find(|item| item["matter_id"] == args["matter_id"])
            }) {
                let mut summary = item.clone();
                summary["current"] = false.into();
                summary["summary_only"] = true.into();
                return Ok(summary);
            }
        }
        let rows = app.db.work_matters(owner, aid, sid)?;
        if action == "inspect" {
            if matches!(args["view"].as_str(), Some("usage" | "watches")) {
                let here = catalog(Catalog::inspect_matters(&rows, sid, &json!({"view":"get"})))?;
                let mid = s(&here, "matter_id")?;
                if here["reception"] == true || args.get("matter_id").is_some_and(|v| v != mid) {
                    bail!("Read usage or watch details inside the claimed Matter")
                }
                if args["view"] == "watches" {
                    return Ok(app.db.watches(owner, aid, mid)?);
                }
                let mut summary = app.db.agent_usage(owner, aid, Some(mid), None, None)?;
                summary.as_object_mut().unwrap().remove("runs");
                return Ok(summary);
            }
            return catalog(Catalog::inspect_matters(&rows, sid, args));
        }
        let mid = s(args, "matter_id")?;
        let eid = s(args, "event_id")?;
        let mut receipt = app.db.matter_receipt(owner, aid, mid, eid)?;
        // A private child is intentionally absent from the conversation
        // list. The originating review can follow its own precise receipt,
        // without gaining access to any of the child's other inputs.
        let own_transfer = run["input"]["source"] == "loom"
            && run["input"]["type"] == "matter.review"
            && run["input"]["wakeup_id"].is_string()
            && run["input"]["id"] == eid
            && receipt["source_session_id"] == sid;
        if !own_transfer
            && !rows
                .as_array()
                .is_some_and(|rows| rows.iter().any(|m| m["matter_id"] == mid))
        {
            bail!("not found: Matter")
        }
        if let Some(fields) = receipt.as_object_mut() {
            fields.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "matter_id"
                        | "event_id"
                        | "matter_revision"
                        | "seq"
                        | "state"
                        | "marked"
                        | "reason"
                )
            });
        }
        return Ok(receipt);
    }
    let actor = catalog(cat.get_agent(owner, false, aid))?;
    let can_manage = |id: &str| -> Result<bool> {
        Ok((!granted(&actor) || granted(&run["agent_snapshot"]))
            && catalog(cat.elevated(&actor, id))?)
    };
    let full = can_manage(s(call, "tool_id")?)?;
    let mut request = args.clone();
    let mut key = cid;
    let mut expected = Value::Null;
    if action == "apply" {
        key = s(args, "plan_ref")?;
        let (plan, saved) = catalog(cat.load_management_plan(run, key))?;
        if let Some(v) = saved {
            return Ok(v);
        }
        expected = plan["hash"].clone();
        request = plan["request"].clone();
    }
    let resource = request["resource"].as_str().unwrap_or("agent").to_owned();
    let op = request["operation"].as_str().unwrap_or("").to_owned();
    let view = request["view"].as_str().unwrap_or("").to_owned();
    let mut target = request["target"].as_str().map(String::from);
    if resource == "agent" && action == "inspect" && matches!(view.as_str(), "ingress" | "usage") {
        if target.as_deref().is_some_and(|t| t != "self" && t != aid) {
            bail!("Use target=self")
        }
        if view == "usage" {
            let mut summary =
                app.db
                    .session_usage(owner, &app.db.get(owner, "session", sid)?, &actor)?;
            if let Some(obj) = summary.as_object_mut() {
                obj.remove("runs");
                obj.remove("suggestions");
            }
            return Ok(json!({"scope":"current_session","usage":summary}));
        }
        return events::ingress(app, &actor, run, &request).await;
    }
    if (resource == "matter" && op == "watch_event" && matches!(action, "preview" | "apply"))
        || (action == "control"
            && matches!(op.as_str(), "pause_watch" | "resume_watch" | "stop_watch"))
    {
        return events::manage(app, &actor, run, action, key, &request, &expected).await;
    }
    if let Some(name) = &target
        && !(action == "apply" && resource == "agent" && op == "create")
        && (resource == "agent" && matches!(action, "inspect" | "preview" | "apply" | "dispatch")
            || resource == "capability"
            || (resource == "runtime" && view == "models")
            || resource == "session" && (op == "create" || view == "list"))
    {
        let a = catalog(cat.management_target(owner, name, aid))?;
        if !full && a["id"] != aid && action != "dispatch" {
            bail!(
                "forbidden: only your own settings are visible. Check remote_agent_inspect(resource=capability,view=access) for admin tools"
            )
        }
        target = Some(s(&a, "id")?.to_owned());
        request["target"] = a["id"].clone();
    }
    let own = |name: &str, data: &Value| catalog(cat.own_resource(run, dir, name, data, key));
    let scoped = |action: &str, arg: &Value| -> Result<Value> {
        let agents = if full {
            let list = catalog(cat.list_agents(owner, false))?;
            Value::Array(
                objects(&list)
                    .into_iter()
                    .map(|v| v["id"].clone())
                    .collect(),
            )
        } else {
            json!([aid])
        };
        Ok(app.db.local_session_action(
            owner,
            &agents,
            (!full).then_some(run),
            action,
            arg,
            key,
            app.cfg.max_rounds,
        )?)
    };
    match action {
        "inspect" => {
            if view == "docs" {
                return catalog(cat.management_guide(args));
            }
            match resource.as_str() {
                "agent" if view == "list" || (target.is_none() && view.is_empty()) => {
                    return catalog(cat.management_agents(owner, args));
                }
                "agent" if target.as_deref().is_some_and(|s| s != aid) => {
                    let a = catalog(cat.get_agent(owner, false, target.as_ref().unwrap()))?;
                    return catalog(cat.inspect_managed(&a, args));
                }
                "agent" if view == "context" => {
                    return super::super::preview_change(app, owner, sid, aid, None);
                }
                "agent" if matches!(view.as_str(), "" | "get" | "history") => {
                    return own(if view.is_empty() { "get" } else { &view }, args);
                }
                "capability" | "agent" | "runtime" if resource != "runtime" || view == "models" => {
                    let kind = match view.as_str() {
                        "list" | "" if resource == "capability" && args.get("kind").is_none() => {
                            "app"
                        }
                        "models" => "model",
                        "workspaces" => "workspace",
                        "tools" => "tool",
                        "toolsets" => "toolset",
                        "apps" => "app",
                        _ => "",
                    };
                    if !kind.is_empty() {
                        request["kind"] = kind.into()
                    }
                    if target.as_deref().is_some_and(|s| s != aid) {
                        let other = catalog(cat.get_agent(owner, false, target.as_ref().unwrap()))?;
                        request["view"] = "capabilities".into();
                        return catalog(cat.inspect_managed(&other, &request));
                    }
                    let mut v = own("capabilities", &request)?;
                    if let Some(items) = v["items"].as_array_mut() {
                        for item in items.iter_mut() {
                            if matches!(item["kind"].as_str(), Some("app" | "workspace")) {
                                item["delegable"] = json!(
                                    full && item["management"] != true
                                        && item["app"] != "code-mode"
                                        && item["app"] != "remote-agent"
                                );
                            }
                        }
                    }
                    return Ok(v);
                }
                "runtime" if full && matches!(view.as_str(), "plugin" | "plugins") => {
                    return catalog(cat.local_plugin(&actor, &view, args, cid, true));
                }
                "runtime" => {
                    let manage_agents =
                        can_manage("remote_agent.preview")? && can_manage("remote_agent.apply")?;
                    return Ok(
                        json!({"capability_mode":actor["capability_mode"],"work_mode":actor["work_mode"].as_str().unwrap_or("session"),"can_manage_agents":manage_agents,"models":own("capabilities",&json!({"kind":"model"}))?,"next":"Use capability/apps, runtime/plugins or view docs for details."}),
                    );
                }
                "session" | "run" => return scoped("inspect", &request),
                _ => bail!("invalid view: inspect with view=docs for the supported views"),
            }
        }
        "dispatch" => {
            if let Some(id) = target {
                if args.get("session_id").is_some() {
                    bail!("choose target or session_id")
                }
                return Ok(app
                    .db
                    .dispatch_local(w, &id, args, cid, app.cfg.max_rounds)?);
            }
            return scoped("dispatch", args);
        }
        "track" => {
            let read = || -> Result<Value> {
                if let Some(id) = args["operation_id"].as_str() {
                    if id.starts_with("plan_") {
                        let (_, result) = catalog(cat.load_management_plan(run, id))?;
                        return Ok(result.unwrap_or(json!({"status":"not_applied"})));
                    }
                    if let Ok(mut v) = app.db.own_delivery_result(owner, aid, id) {
                        crate::catalog::redact(&mut v);
                        return Ok(v);
                    }
                }
                scoped("track", args)
            };
            let mut result = read()?;
            if args["wait"] == true
                && call["parent_id"].is_null()
                && matches!(
                    result["status"].as_str(),
                    Some("queued" | "running" | "waiting" | "pending")
                )
                && let Some(child) = result["run_id"].as_str().or_else(|| result["id"].as_str())
                && app.db.wait_local_result(w, cid, child)?
            {
                return Ok(pending(cid));
            }
            if full
                && result["status"] == "completed"
                && (args["run_id"].is_string() || args["operation_id"].is_string())
            {
                app.db.attach_delivery_evidence(owner, aid, &mut result)?;
            }
            return Ok(result);
        }
        "control" if op == "refresh_catalog" => {
            if !full {
                bail!("forbidden: request admin remote_agent.control to refresh the shared catalog")
            }
            let plugin = target
                .as_deref()
                .context("provide the OI plugin instance id as target")?;
            catalog(cat.check_plugin_owner(owner, plugin))?;
            let _ = catalog(cat.refresh_oi(plugin).await)?;
            return Ok(
                json!({"status":"completed","instance":plugin,"effective":"next run, or refresh the selected tools"}),
            );
        }
        "control" => return scoped("control", args),
        "apply" | "preview" => {}
        _ => bail!("unknown management action"),
    }
    let applying = action == "apply";
    let mut summary = match resource.as_str() {
        "agent" if target.as_deref() == Some(aid) => {
            if !matches!(op.as_str(), "update" | "restore") {
                bail!("self management supports update and restore")
            }
            if applying {
                let data = json!({"expected_revision":request["expected_revision"],"patch":request["desired"],"revision":request["revision"]});
                let v = own(&op, &data)?;
                return catalog(cat.record_management_result(owner, key, &v));
            }
            request["expected_revision"] = actor["revision"].clone();
            if op == "restore" {
                own("preview_restore", &request)?
            } else if args.get("routing_cases").is_some() || args["desired"].get("matter").is_some()
            {
                own(
                    "preview",
                    &json!({"routing_cases":args["routing_cases"],"patch":args["desired"]}),
                )?
            } else {
                let preview =
                    super::super::preview_change(app, owner, sid, aid, Some(&args["desired"]))?;
                json!({"revision":actor["revision"],"diff":preview["diff"],"change":preview["change"]})
            }
        }
        "agent" if full => {
            if applying {
                return catalog(cat.commit_managed_agent(&actor, &request, &expected, key));
            }
            if op == "create" {
                if target.is_some() {
                    bail!("omit target for create")
                }
                request["target"] = json!(format!("agent-{}", uuid::Uuid::new_v4().simple()));
            }
            catalog(cat.plan_managed_agent(&actor, &request))?
        }
        "session" => {
            let info = scoped("preview", &request)?;
            if applying {
                if Catalog::fingerprint(&info) != expected {
                    bail!("session changed, preview again")
                }
                request["expected_revision"] = info["revision"].clone();
                let result = scoped("apply", &request)?;
                return catalog(cat.record_management_result(owner, key, &result));
            }
            info
        }
        "runtime" if full && matches!(op.as_str(), "install_plugin" | "update_plugin") => {
            let info = catalog(cat.local_plugin(&actor, &op, &request, key, true))?;
            if applying {
                if Catalog::fingerprint(&info) != expected {
                    bail!("plugin changed, preview again")
                }
                request["expected_revision"] = info["revision"].clone();
                return catalog(cat.local_plugin(&actor, &op, &request, key, false));
            }
            info
        }
        _ => bail!(
            "forbidden: for self changes use target=self. To manage another Agent request this admin tool with remote_agent_access(ref=admin, actions=[remote_agent.{action}], reason), unless banned"
        ),
    };
    if summary["status"] == "needs_input" {
        return Ok(summary);
    }
    let hash = Catalog::fingerprint(&summary);
    if let Some(map) = summary.as_object_mut() {
        map.remove("candidate");
    }
    let plan = json!({"request":request,"hash":hash});
    summary["plan_ref"] = catalog(cat.management_plan(run, &plan))?.into();
    summary["status"] = "ready".into();
    Ok(summary)
}
