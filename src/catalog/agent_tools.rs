//! One local management surface. Plans contain resolved data and are bound to
//! the authenticated owner, agent and conversation. The model only sees a reference.
use super::*;
use loom_core::db::{OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
mod matter;
pub(super) const NAMES: &[&str] = &[
    "remote_agent.inspect",
    "remote_agent.access",
    "remote_agent.preview",
    "remote_agent.apply",
    "remote_agent.dispatch",
    "remote_agent.control",
    "remote_agent.track",
];

pub(super) fn descriptor(name: &str, matter_mode: bool) -> Value {
    let action = name.strip_prefix("remote_agent.").unwrap();
    let mut schema =
        crate::store::management_schema(action, false).expect("internal management contract");
    if matter_mode {
        matter::extend(action, &mut schema);
    }
    let mut desc = schema
        .as_object_mut()
        .unwrap()
        .remove("description")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
    desc.push_str(match action {
 "inspect"=>" To inspect your own Agent settings use target=self. For creating an Agent, go straight to preview; matching, permission and model checks are automatic. To find actions, access status, device IDs or hosts use resource=capability, view=discover and optional query. Use view=access for permissions, pending requests, built-ins and administrator tools. Request the corresponding admin action via remote_agent_access before managing another agent if needed. Use view=apps to browse configurations. Here target is an Agent, never an app. For session history use track with view=events and session_id. view=docs searches the management guide.",
 "preview"=>" Create in one preview: {resource:'agent',operation:'create',desired:{name:'Helper',instructions:{owner:'...'},capabilities:['example-app']}}. For an explicitly requested full Agent set desired.capability_mode='full' and omit capabilities. Apply returns the Agent ID and modes. Omit target on create. For self updates use target=self and inspect your writable_fields. Tool permissions go through remote_agent_access. For runtime install_plugin use desired={package,version} from the catalog. For update_plugin set target to the instance and supply only changed enabled, version or settings.",
 "dispatch"=>" When delegating to another Agent use its id. Ask the recipient to verify requested outputs and return short receipts (exact paths, sizes, hashes or record references) in the reply. Respect the producing app's storage scope. Track the operation before reporting completion.",
 "track"=>" For operation_id or run_id set wait=true and keep tracking the same operation until terminal. For your completed handoffs, check delivery_evidence before making more calls. Use verified file receipts and exact record references. An app exchange path is relative to its producer, not a workspace or shell path.",
 _=>""
 });
    if action == "inspect" {
        desc.push_str(" For current Session token usage and input cache use resource=agent,target=self,view=usage.");
    }
    json!({"id":name,"description":desc,"input_schema":schema,"direct":true,"source":"builtin","requires_approval":false,"revision":"1"})
}
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn score(need: &str, labels: &[&str], text: &str) -> usize {
    let n = norm(need);
    if n.is_empty() {
        return 0;
    }
    let mut best = 0;
    for label in labels {
        let l = norm(label);
        if l == n {
            return 1000;
        }
        if n.chars().count() >= 2 && l.starts_with(&n) {
            best = best.max(800)
        }
    }
    let text = norm(text);
    if n.chars().count() >= 2 && text.contains(&n) {
        return best.max(600);
    }
    let chars = n.chars().collect::<Vec<_>>();
    let hits = chars
        .windows(2)
        .filter(|w| text.contains(&w.iter().collect::<String>()))
        .count();
    if hits > 0 && hits * 2 >= chars.len().saturating_sub(1) {
        best = best.max(hits.min(100));
    }
    best
}
fn merge_selection(dst: &mut Value, choice: &Value) {
    if !dst.is_array() {
        *dst = json!([])
    }
    let a = dst.as_array_mut().unwrap();
    if let Some(existing) = a.iter_mut().find(|x| x["ref"] == choice["ref"]) {
        if let Some(actions) = existing["actions"].as_array_mut() {
            if let Some(other) = choice["actions"].as_array() {
                for t in other {
                    if !actions.contains(t) {
                        actions.push(t.clone())
                    }
                }
            } else {
                *existing = choice.clone()
            }
        }
    } else {
        a.push(choice.clone())
    }
}

impl Catalog {
    // Embedded Chat hosts can explicitly select the low-level bindings
    // without admitting remote_agent.dispatch. Keep their existing contract.
    pub(crate) fn standalone_chat_matters(&self, owner: &str, run: &Value) -> bool {
        let agent = &run["agent_snapshot"];
        agent.get("work_mode").is_none()
            || (agent["work_mode"] == "matter"
                && !includes(&agent["basic_tools_disabled"], "remote_agent.dispatch")
                && self.builtin_limits.get(owner).is_some_and(|ids| {
                    !ids.contains("remote_agent.dispatch")
                        && (ids.contains("start_matter") || ids.contains("forward_to_matter"))
                }))
    }
    /// Only expose a Matter's public summary to another thread. Apply search
    /// after projection so a private goal or Session ID can't match a query.
    pub(crate) fn inspect_matters(rows: &Value, sid: &str, args: &Value) -> R<Value> {
        let summaries = array(rows).filter(|m|m["reception"]!=true || args["view"]=="get").map(|m| {
            if m["reception"]==true {
                return json!({"matter_id":m["matter_id"],"current":true,"reception":true,"next":"No topic claimed. Answer casual questions directly. To follow up on new work, dispatch operation=start_matter with placement=current."})
            }
            let mut item = json!({
                "matter_id":m["matter_id"],"title":m["title"],"status":m["status"],
                "revision":m["revision"],"current":m["session_id"] == sid
            });
            if args["view"] == "get" {
                item["model_override"] = m["model_override"].clone();
                if item["current"] == true {
                    item["goal"] = m["goal"].clone();
                    for k in ["completion_condition","next","due_at","needs_review","evidence"] {
                        if let Some(value)=m.get(k) {item[k]=value.clone();}
                    }
                }
            }
            item
        });
        if args["view"] == "get" {
            return summaries
                .into_iter()
                .find(|m| {
                    args.get("matter_id")
                        .map_or(m["current"] == true, |id| m["matter_id"] == *id)
                })
                .ok_or_else(|| {
                    "not found: inspect resource=matter, view=list for visible matters".into()
                });
        }
        management::page(summaries.collect(), args)
    }
    pub(crate) fn management_guide(&self, args: &Value) -> R<Value> {
        let mut page = args.clone();
        if !page["limit"].is_number() {
            page["limit"] = 5.into()
        }
        let rows = concat!(
            include_str!("../../docs/spec/reference/agent-management.md"),
            "\n\n",
            include_str!("../../docs/spec/reference/agent-access.md")
        )
        .replace("\r\n", "\n")
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .collect();
        management::page(rows, &page)
    }
    pub(crate) fn management_agents(&self, owner: &str, args: &Value) -> R<Value> {
        management::page(array(&self.list_agents(owner,false)?).map(|a|json!({"id":a["id"],"name":a["name"],"description":a["description"],"capability_mode":a["capability_mode"],"work_mode":a["work_mode"].as_str().unwrap_or("session")})).collect(),args)
    }
    pub(crate) fn management_target(&self, owner: &str, target: &str, actor: &str) -> R<Value> {
        if target == "self" {
            return self.get_agent(owner, false, actor);
        }
        if let Ok(a) = self.get_agent(owner, false, target) {
            return Ok(a);
        }
        let rows = self.list_agents(owner, false)?;
        let mut matches = array(&rows).filter(|a| a["name"] == target);
        let a = matches
            .next()
            .ok_or("not found: inspect visible agents to choose a target")?;
        if matches.next().is_some() {
            return Err("ambiguous name: inspect agents and select a unique id".into());
        }
        Ok(a.clone())
    }
    pub(crate) fn inspect_managed(&self, a: &Value, args: &Value) -> R<Value> {
        match args["view"].as_str().unwrap_or("get") {
            "history" => management::history(&self.db()?, string(a, "id")?, args),
            "capabilities" => management::page(
                array(&self.capability_rows(a, false)?).cloned().collect(),
                args,
            ),
            "get" => {
                let mut v = management::project(a.clone(), &args["fields"]);
                v["capability_mode"] = a["capability_mode"].clone();
                Ok(v)
            }
            _ => Err("invalid Agent view".into()),
        }
    }
    pub(crate) fn management_choices(&self, actor: &Value) -> R<Value> {
        let rows = self.capability_rows(actor, false)?;
        Ok(Value::Array(
            array(&rows)
                .filter(|r| {
                    r["ready"] == true
                        && r["management"] != true
                        && r["app"] != "code-mode"
                        && r["app"] != "remote-agent"
                })
                .map(|row| {
                    let mut c = json!({"ref":row["ref"]});
                    if row["whole"] != true {
                        c["actions"] =
                            Value::Array(array(&row["actions"]).map(|a| a["id"].clone()).collect())
                    }
                    c
                })
                .collect(),
        ))
    }
    pub(crate) fn resolve_management_spec(
        &self,
        owner: &str,
        desired: &Value,
        allowed: &Value,
    ) -> R<Value> {
        let mut spec = desired.clone();
        let mut missing = vec![];
        let mut choices = vec![];
        let mut resolved = vec![];
        let needs = spec
            .as_object_mut()
            .ok_or("invalid: desired must be an object")?
            .remove("capabilities")
            .unwrap_or(json!([]));
        let needs = needs
            .as_array()
            .filter(|a| a.len() <= 64)
            .ok_or("invalid: capabilities must be an array of short names")?;
        let probe = json!({"owner":owner,"id":"capability-query","tools":[],"allowed_selection":allowed,"grants":{}});
        if let Some(q) = spec["model"].as_str() {
            let models = self.allowed_models(&probe);
            let matches = models
                .iter()
                .filter(|m| norm(m) == norm(q))
                .collect::<Vec<_>>();
            if models.iter().any(|m| m == q) {
            } else if let [m] = matches.as_slice() {
                spec["model"] = json!(m)
            } else if matches.is_empty() {
                missing.push(json!({"model":q,"available":models,"next":"Choose an available model or configure a provider."}))
            } else {
                choices.push(json!({"model":q,"candidates":matches}))
            }
        }
        if !needs.is_empty() {
            let members = self.capability_members(&probe, OiScope::AllowedInstances)?;
            let rows = Self::rows_from_members(&probe, false, &members)?;
            for need in needs {
                let q = need
                    .as_str()
                    .filter(|s| !norm(s).is_empty() && s.len() <= 512)
                    .ok_or("invalid: use capability names or descriptions")?;
                let mut candidates = vec![];
                let mut best = 0;
                for r in array(&rows).filter(|r| r["ready"] == true && r["management"] != true) {
                    let Some(grant) = array(allowed).find(|a| a["ref"] == r["ref"]) else {
                        continue;
                    };
                    let labels = ["ref", "name", "app", "instance_ref", "alias"]
                        .iter()
                        .filter_map(|k| r[k].as_str())
                        .collect::<Vec<_>>();
                    let text = members
                        .iter()
                        .filter(|m| m["capability_ref"] == r["ref"])
                        .map(|m| {
                            format!("{} {}", m["description"], m["binding"]["source"]["action"])
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let weight = score(q, &labels, &text);
                    if weight == 0 || weight < best {
                        continue;
                    }
                    if weight > best {
                        candidates.clear();
                        best = weight;
                    }
                    candidates.push((grant, r));
                }
                match candidates.as_slice() {
           []=>missing.push(json!({"capability":q,"next":"Inspect apps. Use an exact app name if present. Otherwise check the OI connection, grant or installation and preview again."})),
           [(grant,r)]=>{merge_selection(&mut spec["default_selection"],grant);resolved.push(json!({"requested":q,"app":r["app"],"ref":r["ref"],"host":r["host_name"]}))},
           _=>choices.push(json!({"capability":q,"candidates":candidates.iter().map(|(_,r)|json!({"ref":r["ref"],"app":r["app"],"host":r["host_name"]})).collect::<Vec<_>>() }))
         }
            }
        }
        Ok(
            json!({"resolved":{"model":spec["model"],"apps":resolved},"desired":spec,"missing":missing,"choices":choices}),
        )
    }
    pub(crate) fn management_plan(&self, run: &Value, plan: &Value) -> R<String> {
        let key = format!("plan_{}", uuid::Uuid::new_v4().simple());
        let body = json!({"actor":run["agent_id"],"session":run["session_id"],"plan":plan,"expires":chrono::Utc::now().timestamp()+1800});
        self.db()?
            .execute(
                "INSERT INTO requests(owner,op,key,request,resource) VALUES(?,?,?,?,?)",
                params![string(run, "owner")?, "ra.plan", key, body.to_string(), ""],
            )
            .map_err(err)?;
        Ok(key)
    }
    pub(crate) fn load_management_plan(&self, run: &Value, key: &str) -> R<(Value, Option<Value>)> {
        let (raw, result): (String, String) = self
            .db()?
            .query_row(
                "SELECT request,resource FROM requests WHERE owner=? AND op='ra.plan' AND key=?",
                params![string(run, "owner")?, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?
            .ok_or("unknown plan_ref, preview again")?;
        let body: Value = serde_json::from_str(&raw).map_err(err)?;
        if body["actor"] != run["agent_id"] || body["session"] != run["session_id"] {
            return Err("forbidden: plan belongs to another conversation".into());
        }
        if result.is_empty()
            && body["expires"].as_i64().unwrap_or_default() <= chrono::Utc::now().timestamp()
        {
            return Err("expired plan, preview again".into());
        }
        Ok((
            body["plan"].clone(),
            if result.is_empty() {
                None
            } else {
                Some(serde_json::from_str(&result).map_err(err)?)
            },
        ))
    }
    pub(crate) fn record_management_result(
        &self,
        owner: &str,
        key: &str,
        value: &Value,
    ) -> R<Value> {
        self.db()?.execute("UPDATE requests SET resource=? WHERE owner=? AND op='ra.plan' AND key=? AND resource=''",params![value.to_string(),owner,key]).map_err(err)?;
        Ok(value.clone())
    }
}

impl Catalog {
    // Return a candidate to be fingerprinted and revalidated at commit. No grants
    // or trusted metadata can come from the model's desired object.
    pub(crate) fn plan_managed_agent(&self, actor: &Value, request: &Value) -> R<Value> {
        if !self.elevated(actor, "remote_agent.preview")? {
            return Err("forbidden: Agent management preview is not allowed".into());
        }
        self.managed_agent_candidate(actor, request)
    }
    fn managed_agent_candidate(&self, actor: &Value, request: &Value) -> R<Value> {
        let owner = string(actor, "owner")?;
        let op = string(request, "operation")?;
        let key = string(request, "target")?;
        if key == actor["id"] {
            return Err("forbidden: use the self policy".into());
        }
        let old = if op == "create" {
            Value::Null
        } else {
            self.get_agent(owner, false, key)?
        };
        if op == "delete" {
            if request.get("desired").is_some() {
                return Err("invalid: delete accepts only target".into());
            }
            return Ok(
                json!({"revision":old["revision"],"id":key,"name":old["name"],"remove":true}),
            );
        }
        // Only the catalog lookup needs the owner's delegable choices.
        let mut catalog_scope = actor.clone();
        catalog_scope["capability_mode"] = "full".into();
        let allowed = self.management_choices(&catalog_scope)?;
        let mut desired = request.get("desired").cloned().unwrap_or(json!({}));
        if op == "restore" {
            if request.get("desired").is_some() {
                return Err("invalid: restore accepts revision, not desired".into());
            }
            let mut fields = modes::FULL_EDIT.to_vec();
            fields.push("work_mode");
            desired = self.restore_patch(&old, &fields, string(request, "revision")?)?;
            let previous = self.version("agent", key, string(request, "revision")?)?;
            if previous["instructions"]["owner"] != old["instructions"]["owner"] {
                if !desired["instructions"].is_object() {
                    desired["instructions"] = json!({})
                }
                desired["instructions"]["owner"] = previous["instructions"]["owner"].clone();
            }
            if let Some(t) = desired.get_mut("tools") {
                let mut o = json!({"tools":t.clone()});
                modes::remove_retired_bindings(&mut o);
                *t = o["tools"].clone();
            }
        }
        for k in desired.as_object().ok_or("invalid desired")?.keys() {
            if !matches!(
                k.as_str(),
                "name"
                    | "description"
                    | "instructions"
                    | "system_prompt"
                    | "model"
                    | "inference"
                    | "avatar"
                    | "webui"
                    | "tools"
                    | "extensions"
                    | "capabilities"
                    | "capability_mode"
                    | "work_mode"
                    | "max_rounds"
                    | "default_selection"
            ) {
                return Err(format!(
                    "invalid managed field: {k}. Use capabilities to select apps."
                ));
            }
        }
        let mut resolved = self.resolve_management_spec(owner, &desired, &allowed)?;
        if array(&resolved["missing"]).next().is_some()
            || array(&resolved["choices"]).next().is_some()
        {
            resolved["status"] = json!("needs_input");
            return Ok(resolved);
        }
        let mut patch = resolved["desired"].take();
        if let Some(v) = patch.as_object_mut().unwrap().remove("avatar") {
            if !patch["webui"].is_object() {
                patch["webui"] = json!({})
            }
            patch["webui"]["avatar"] = v;
        }
        let mut next = if op == "create" {
            let name = string(&patch, "name")?.trim();
            if name.is_empty() {
                return Err("invalid: supply desired.name".into());
            }
            if array(&self.list_agents(owner, false)?).any(|a| a["name"] == name) {
                return Err(
                    "conflict: name already used, inspect existing Agent before creating".into(),
                );
            }
            self.prepare_agent(owner, true, json!({"id":key,"name":name}))?
        } else {
            old.clone()
        };
        if let Some(requested) = patch.get("default_selection") {
            if !requested.is_array() {
                return Err("invalid selection".into());
            }
            for choice in array(requested) {
                if !array(&allowed).any(|grant| {
                    grant["ref"] == choice["ref"]
                        && (!grant["actions"].is_array()
                            || choice["actions"].is_array()
                                && array(&choice["actions"])
                                    .all(|x| array(&grant["actions"]).any(|y| x == y)))
                }) {
                    return Err("forbidden: outside delegable capabilities".into());
                }
                merge_selection(&mut next["allowed_selection"], choice)
            }
            if desired.get("capabilities").is_some() {
                let mut defaults = next["default_selection"].clone();
                for choice in array(requested) {
                    merge_selection(&mut defaults, choice)
                }
                patch["default_selection"] = defaults;
            }
        }
        self.patch_mode(&mut next, &patch, true)?;
        management::owner_patch(&mut next, &mut patch)?;
        merge(&mut next, &patch);
        let next = management::normalized(next)?;
        self.validate_agent(&next, old.is_object().then_some(&old))?;
        Ok(
            json!({"id":key,"name":next["name"],"revision":old["revision"],"resolved":resolved["resolved"],
        "capability_mode":next["capability_mode"],"work_mode":next["work_mode"].as_str().unwrap_or("session"),
        "changes":management::receipt(&next,&patch),"candidate":next}),
        )
    }
    pub(crate) fn commit_managed_agent(
        &self,
        actor: &Value,
        request: &Value,
        expected: &Value,
        key: &str,
    ) -> R<Value> {
        let owner = string(actor, "owner")?;
        let id = string(request, "target")?;
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let current = self.get_agent(owner, false, string(actor, "id")?)?;
        if !self.elevated(&current, "remote_agent.apply")? {
            return Err("forbidden: management permission changed".into());
        }
        let mut checked = self.managed_agent_candidate(&current, request)?;
        if sha(&checked) != *expected {
            return Err("conflict: Agent or available capabilities changed, preview again".into());
        }
        let audit = json!({"source":"remote-agent","actor":actor["id"],"request_id":key,"operation":request["operation"]});
        let mut result = if request["operation"] == "delete" {
            let agent = self.get_agent(owner, false, id)?;
            Self::retire_agent_locked(&tx, &agent, audit)?
        } else {
            let next = checked["candidate"].take();
            let saved = Self::save_agent_locked(
                &tx,
                id,
                Some(checked["revision"].as_str().unwrap_or("")),
                &self.agent_path(id)?,
                next,
                audit,
            )?;
            json!({"id":id,"name":saved["name"],"revision":saved["revision"],"resolved":checked["resolved"],"effective":checked["changes"]["effective"],"capability_mode":saved["capability_mode"],"work_mode":checked["work_mode"]})
        };
        result["status"] = json!("completed");
        if tx.execute("UPDATE requests SET resource=? WHERE owner=? AND op='ra.plan' AND key=? AND resource=''",params![result.to_string(),owner,key]).map_err(err)?!=1{return Err("conflict: plan already committed".into())}
        tx.commit().map_err(err)?;
        if request["operation"] == "delete" && !crate::database::shared() {
            let _ = self.cleanup_retired_agent(id);
        }
        Ok(result)
    }
    pub(crate) fn fingerprint(v: &Value) -> Value {
        json!(sha(v))
    }
    pub(crate) fn local_plugin(
        &self,
        actor: &Value,
        op: &str,
        args: &Value,
        key: &str,
        preview: bool,
    ) -> R<Value> {
        let owner = string(actor, "owner")?;
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(err)?;
        let result = if op == "install_plugin" {
            // Local installs only select immutable, already validated packages.
            // Retain their original manifests, templates and revision.
            let d = &args["desired"];
            if d.get("source").is_some_and(|s| s != "catalog") {
                return Err("invalid: use a registered catalog package".into());
            }
            let name = resources::editable_package(string(d, "package")?)?;
            let ver = id(string(d, "version")?)?;
            let current = self.check_plugin_owner(owner, name)?;
            let package = self.get("package", &format!("{name}/{ver}"))?;
            if preview {
                json!({"package":name,"version":ver,"revision":package["revision"],
                    "instance_revision":current.as_ref().map(|p| &p["revision"])})
            } else {
                self.plugin_install_receipt(&tx, owner, &package, true)?
            }
        } else {
            // The local caller already passed the per-tool check. Restrict
            // native resource handling to instances in this owner's catalog.
            let mut entry = json!({"owner":owner,"principal":actor["id"]});
            if op == "plugins" {
                entry["plugins"] = self
                    .all("plugin")?
                    .into_iter()
                    .filter(|v| resources::plugin_in_scope(v, owner))
                    .map(|v| v["id"].clone())
                    .collect::<Value>();
            } else {
                let target = string(args, "target")?;
                let plugin = self
                    .check_plugin_owner(owner, target)?
                    .ok_or("not found: plugin")?;
                entry["plugins"] = json!([target]);
                if op == "update_plugin" {
                    entry["packages"] = json!([plugin["package"]]);
                    entry["fields"] = json!(["enabled", "version", "settings"]);
                }
            }
            self.remote_action(
                &tx,
                &entry,
                &format!("runtime.{op}"),
                args,
                actor["id"].as_str(),
                key,
                preview,
            )?
        };
        if !preview {
            if tx.execute("UPDATE requests SET resource=? WHERE owner=? AND op='ra.plan' AND key=? AND resource=''",params![result.to_string(),owner,key]).map_err(err)? != 1 {
                return Err("conflict: plan already committed".into());
            }
        }
        tx.commit().map_err(err)?;
        Ok(result)
    }
}
