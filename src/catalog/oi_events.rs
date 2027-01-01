//! Event catalogs use the same connection, owner and instance peer as OI
//! actions. A publisher need not have any callable actions.
use super::*;
use mlua::LuaSerdeExt;
use reqwest::{Method, Response};

fn peer(settings: &Value, key: &str) -> R<Option<oi_http::InstancePeers>> {
    oi_http::instance_peers(string(settings, "ois_instance_id")?, key)
}

impl Catalog {
    fn event_link(&self, agent: &Value, key: &str) -> R<Value> {
        let plugin = self.oi_instance(key)?;
        let settings = self.get("settings", key)?;
        let owner = string(agent, "owner")?;
        if plugin["enabled"] != true
            || plugin["oi_setup_pending"] == true
            || (settings["workspace_owner"].is_string()
                && settings["workspace_owner"] != owner
                && !includes(&plugin["allowed_owners"], owner))
            || matches!(self.managed_access(agent, key)?, ManagedAccess::Denied)
        {
            return Err("OI connection unavailable to this Agent".into());
        }
        Ok(settings)
    }
    async fn live_events(&self, settings: &Value, key: &str) -> R<Vec<Value>> {
        let peers = peer(settings, key)?;
        let aliases: BTreeSet<Option<&str>> = match &peers {
            Some(peers) => peers.values().map(|a| Some(a.as_str())).collect(),
            None => [None].into_iter().collect(),
        };
        let mut items = vec![];
        for alias in aliases {
            let dir = self.oi_http_instances(settings, alias).await?;
            for inst in dir.instances {
                let iid = string(&inst, "id")?;
                if inst["ready"] != true
                    || peers.as_ref().and_then(|p| p.get(iid)).map(String::as_str) != alias
                {
                    continue;
                }
                for ev in array(&inst["events"]) {
                    let source = &ev["source"];
                    if ev["name"] != source["event"]
                        || !ev["name"].is_string()
                        || !source["app"].is_string()
                    {
                        continue;
                    }
                    items.push(json!({"connection":key,"instance_ref":iid,"app":source["app"],"channel":source["channel"],
                        "event":ev["name"],"description":ev["description"],"schema":ev["schema"],"revision":ev["revision"],
                        "binding":sha(&json!([oi_workspace::binding_revision(settings),alias]))}));
                }
            }
        }
        Ok(items)
    }
    pub(crate) async fn event_sources(&self, agent: &Value, args: &Value) -> R<Value> {
        let mut rows = vec![];
        let mut issues = vec![];
        for inst in self
            .all("plugin")?
            .iter()
            .filter(|i| i["package"] == "internal-tools" && i["enabled"] == true)
        {
            let key = string(inst, "id")?;
            if args.get("connection").is_some_and(|v| v != key) {
                continue;
            }
            let Ok(settings) = self.event_link(agent, key) else {
                continue;
            };
            match self.live_events(&settings, key).await {
                Ok(v) => rows.extend(v),
                Err(_) => {
                    issues.push(json!({"connection":key,"status":"event catalog unavailable"}))
                }
            }
        }
        for row in &mut rows {
            row.as_object_mut().unwrap().remove("binding");
        }
        rows.sort_by_key(|r| format!("{}:{}:{}", r["connection"], r["instance_ref"], r["event"]));
        let mut page = management::page(rows, args)?;
        page["issues"] = json!(issues);
        Ok(page)
    }

    pub(crate) async fn watch_source(&self, agent: &Value, args: &Value) -> R<Value> {
        let key = string(args, "connection")?;
        let settings = self.event_link(agent, key)?;
        let mut sources = self
            .live_events(&settings, key)
            .await?
            .into_iter()
            .filter(|e| e["instance_ref"] == args["instance_ref"] && e["event"] == args["event"]);
        let src = sources
            .next()
            .ok_or("Event not available. Inspect view=ingress and choose a ready instance.")?;
        if sources.next().is_some() || !src["revision"].is_string() || !src["schema"].is_object() {
            return Err("Need a unique event with a published schema and revision".into());
        }
        Ok(src)
    }

    pub(crate) fn watch_authority(&self, w: &Value) -> R<(Value, Option<String>)> {
        let agent = self.get_agent(string(w, "owner")?, false, string(w, "agent_id")?)?;
        let key = string(w, "connection")?;
        let settings = self.event_link(&agent, key)?;
        let alias = match peer(&settings, key)? {
            Some(peers) => Some(
                peers
                    .get(string(w, "instance_ref")?)
                    .ok_or("Instance peer removed")?
                    .clone(),
            ),
            None => None,
        };
        if w["binding"] != sha(&json!([oi_workspace::binding_revision(&settings), alias])) {
            return Err("OI consumer changed".into());
        }
        Ok((settings, alias))
    }

    pub(crate) async fn open_watch(&self, w: &Value) -> R<Response> {
        let (settings, alias) = self.watch_authority(w)?;
        let (req, _) = self
            .oi_request(
                &settings,
                Method::GET,
                "/api/v1/consumer/events",
                alias.as_deref(),
            )
            .await?;
        let mut req = req
            .header("Accept", "text/event-stream")
            .header("Loom-Expected-Revision", string(w, "event_revision")?)
            .query(&[
                ("instance_ref", string(w, "instance_ref")?),
                ("event", string(w, "event")?),
            ])
            .timeout(std::time::Duration::from_secs(3600));
        if let Some(id) = w["cursor"].as_str() {
            req = req.header("Last-Event-ID", id)
        }
        req.send()
            .await
            .map_err(|_| "OI event stream unavailable".into())
    }
}

pub(crate) fn event_decision(code: &str, schema: &Value, fact: &Value) -> R<&'static str> {
    if code.len() > 16384 || fact.to_string().len() > 65536 {
        return Err("Event or Lua exceeds size limit".into());
    }
    // OI payloads are self-contained. Never resolve an external schema URL.
    fn local(v: &Value) -> bool {
        match v {
            Value::Array(a) => a.iter().all(local),
            Value::Object(m) => m.iter().all(|(k, v)| match k.as_str() {
                "$ref" | "$dynamicRef" | "$recursiveRef" => {
                    v.as_str().is_some_and(|s| s.starts_with('#'))
                }
                _ => local(v),
            }),
            _ => true,
        }
    }
    if !local(schema)
        || !jsonschema::validator_for(schema).is_ok_and(|v| v.is_valid(&fact["payload"]))
    {
        return Err("Event payload does not match the published schema".into());
    }
    let lua = loom_core::plugin::vm().map_err(|_| "Lua unavailable")?;
    let f = matter_routing::load(&lua, code)
        .map_err(|_| "Expected Lua: return function(event) ... end")?;
    let input = lua.to_value(fact).map_err(|_| "Invalid event")?;
    let result = f
        .call::<mlua::Value>(input)
        .map_err(|_| "Event rule failed or exceeded its budget")?;
    match result
        .as_string()
        .as_ref()
        .map(|s| s.as_bytes().to_vec())
        .as_deref()
    {
        Some(b"wake") => Ok("wake"),
        Some(b"collect") => Ok("collect"),
        Some(b"ignore") => Ok("ignore"),
        _ => Err("Event rule must return 'wake', 'collect' or 'ignore'".into()),
    }
}
