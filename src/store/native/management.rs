//! Bound SDK actions use the same Store transaction and authorizations on every replica.
//! Authority comes only from the pinned OIS peer and local entry, never the action body.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
mod sessions;
pub(crate) use sessions::session_doc;

mod contract;
pub(crate) use contract::management_schema;
pub(super) use contract::published_schema;

fn contains(entry: &Value, kind: &str, id: &str) -> bool {
    entry[kind]
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == id))
}
fn invalid(msg: &str) -> StoreError {
    StoreError::Invalid(msg.into())
}
fn from_catalog(reason: String) -> StoreError {
    if reason.starts_with("conflict:") {
        StoreError::Conflict("revision changed".into())
    } else if reason.starts_with("invalid:") {
        invalid("invalid configuration")
    } else {
        StoreError::NotFound
    }
}

fn actor<'a>(c: &Connection, entry: &Value, p: &'a Value) -> Result<Option<&'a str>> {
    let Some(caller) = p.get("caller") else {
        if entry["service_principal"] == true
            && p.get("caller_peer").is_none()
            && entry.get("caller_peer").is_none()
            && entry.get("caller_agents").is_none()
        {
            return Ok(None);
        }
        return Err(StoreError::NotFound);
    };
    let aid = field(caller, "agent_id").map_err(|_| StoreError::NotFound)?;
    let deployment = field(caller, "deployment").map_err(|_| StoreError::NotFound)?;
    if entry["service_principal"] == true
        || field(entry, "caller_peer").map_err(|_| StoreError::NotFound)? != p["caller_peer"]
        || caller["owner"] != entry["owner"]
        || !contains(entry, "caller_agents", aid)
    {
        return Err(StoreError::NotFound);
    }
    let local = c
        .query_row(
            "SELECT value FROM instance_settings WHERE name='instance_id'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    let expected = entry["caller_deployment"].as_str().or(local.as_deref());
    if expected != Some(deployment) {
        return Err(StoreError::NotFound);
    }
    if local.as_deref() != Some(deployment) {
        return Ok(None);
    }
    // An old Run cannot keep acting as a removed or reassigned Agent.
    let present: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM catalog_current a JOIN catalog_versions v USING(kind,id,rev)
         WHERE a.kind='agent' AND a.id=? AND v.document->>'owner'=?)",
        params![aid, field(entry, "owner")?],
        |row| row.get(0),
    )?;
    if !present {
        return Err(StoreError::NotFound);
    }
    Ok(Some(aid))
}

fn scope(realm: &str, from: &str, to: &str, entry: &Value, caller: &Value) -> String {
    json!([
        realm,
        from,
        to,
        entry["principal"],
        entry["instance_ref"],
        entry["caller_peer"],
        caller
    ])
    .to_string()
}
fn add_created(c: &Connection, entry: &mut Value, scope: &str) -> Result<()> {
    if entry["allow_created_agents"] != true {
        return Ok(());
    }
    let owner = field(entry, "owner")?.to_owned();
    let mut ids = entry["agents"].as_array().cloned().unwrap_or_default();
    for row in c
        .prepare("SELECT agent FROM oi_management_grants WHERE owner=? AND scope=?")?
        .query_map(params![owner, scope], |row| row.get::<_, String>(0))?
    {
        ids.push(row?.into());
    }
    entry["agents"] = ids.into();
    Ok(())
}

impl Store {
    pub(crate) fn can_manage(
        &self,
        owner: &str,
        actor: &str,
        action: &str,
        resource: Option<&str>,
        operation: Option<&str>,
        target: Option<&str>,
        field: Option<&str>,
        tool: &Value,
    ) -> bool {
        let mut request = json!({"resource":resource});
        if let Some(t) = target {
            request["target"] = json!(t);
        }
        if let Some(op) = operation {
            request[if matches!(action, "inspect" | "track") {
                "view"
            } else {
                "operation"
            }] = json!(op);
            // Only the kind of change matters for the candidate list. The
            // actual revision is validated when the caller builds a plan.
            if op == "restore" {
                request["revision"] = json!("requested");
            }
        }
        let Ok(op) = contract::operation(action, &request) else {
            return false;
        };
        let b = &tool["binding"];
        if b["source"]["app"] != "remote-agent"
            || b["source"]["action"] != action
            || tool["source"] != "oi"
            || b.get("routing_key") != Some(&Value::Null)
        {
            return false;
        }
        let Some(source) = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.native_config(tool).ok().flatten())
        else {
            return false;
        };
        let Ok(peers) = configured() else {
            return false;
        };
        let Ok(deployment) = self.instance_id() else {
            return false;
        };
        peers
            .values()
            .filter(|p| p.realm == source.realm && p.endpoint == source.endpoint)
            .flat_map(|p| p.entries.iter().map(move |entry| (p, entry)))
            .any(|(p, entry)| {
                entry["instance_ref"] == b["instance_ref"]
                    && entry["action"] == b["member"]
                    && ((action != "access" && entry.get("operations").is_none())
                        || contains(entry, "operations", op))
                    && !(action == "apply" && contains(entry, "preview_only", op))
                    && entry["expected_source"] == b["source"]
                    && entry["owner"] == owner
                    && entry["caller_peer"] == source.peer
                    && entry["caller_deployment"]
                        .as_str()
                        .is_none_or(|d| d == deployment)
                    && contains(entry, "caller_agents", actor)
                    && field.is_none_or(|f| contains(entry, "fields", f))
                    && target.is_none_or(|t| match action {
                        "dispatch" if entry["agent_id"].is_string() => entry["agent_id"] == t,
                        _ if op.starts_with("runtime.") => contains(entry, "plugins", t),
                        "preview" | "apply" if t == actor => false,
                        _ if contains(entry, "agents", t) => true,
                        _ if entry["allow_created_agents"] == true => {
                            let caller =
                                json!({"deployment":deployment,"owner":owner,"agent_id":actor});
                            let key = scope(&p.realm, &p.endpoint, &p.peer, entry, &caller);
                            self.read(|c| {
                                let granted = c.query_row(
                                    "SELECT EXISTS(SELECT 1 FROM oi_management_grants
                                     WHERE owner=? AND scope=? AND agent=?)",
                                    params![owner, key, t],
                                    |r| r.get::<_, bool>(0),
                                )?;
                                Ok(granted)
                            })
                            .unwrap_or(false)
                        }
                        _ => false,
                    })
            })
    }

    pub(super) fn receive_action(
        &self,
        c: &Connection,
        e: &Envelope,
        published: &Value,
        max_rounds: Option<u64>,
    ) -> Result<Value> {
        let p = &e["payload"];
        let request = &p["arguments"];
        let action = field(&published["expected_source"], "action")?;
        let owner = field(published, "owner")?;
        let fixed = published["agent_id"].is_string();
        if published["expected_source"]["app"] != "remote-agent" {
            return Err(StoreError::NotFound);
        }
        let caller = actor(c, published, p)?;
        let schema = published_schema(action, fixed).map_err(|_| StoreError::NotFound)?;
        if !jsonschema::validator_for(&schema)
            .map_err(map_err)?
            .is_valid(request)
        {
            return Err(invalid("invalid action arguments"));
        }
        let scope = scope(
            e.field("realm"),
            e.field("from"),
            e.field("to"),
            published,
            &p["caller"],
        );
        let decision = p["decision_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| e.field("request_id"));
        let key = json!([scope, decision]).to_string();
        let mut entry = published.clone();
        add_created(c, &mut entry, &scope)?;

        // The public action and the specific delegated operation are checked
        // separately. A preview neither commits nor grants the right to apply.
        let applies = action == "apply";
        let preview = action == "preview";
        let mutation = matches!(action, "apply" | "dispatch" | "control" | "access");
        let digest = fingerprint(&json!([published, request]));
        if mutation && let Some(result) = replay(c, owner, "oi.manage", Some(&key), &digest)? {
            return Ok(serde_json::from_str(&result)?);
        }
        let mut policy = published.clone();
        policy.as_object_mut().unwrap().remove("action");
        policy["expected_source"]
            .as_object_mut()
            .unwrap()
            .remove("action");
        let binding = fingerprint(&json!([scope, policy]));
        let mut args = request.clone();
        let mut plan = Value::Null;
        let plan_ref = if applies {
            let reference = field(request, "plan_ref")?;
            if let Some(prior) = replay(c, owner, "oi.applied", Some(reference), &binding)? {
                let result: Value = serde_json::from_str(&prior)?;
                remember(c, owner, "oi.manage", Some(&key), &digest, &prior)?;
                return Ok(result);
            }
            let raw = replay(c, owner, "oi.plan", Some(reference), &binding)?
                .ok_or(StoreError::NotFound)?;
            plan = serde_json::from_str(&raw)?;
            if plan["expires"].as_i64().unwrap_or_default() < now(c)? {
                return Err(StoreError::Conflict("expired plan".into()));
            }
            args = plan["args"].clone();
            args["expected_revision"] = plan["revision"].clone();
            Some(reference)
        } else {
            None
        };
        let op = contract::operation(action, &args)?;
        if ((action == "access" || entry.get("operations").is_some())
            && !contains(&entry, "operations", op))
            || (applies && contains(&entry, "preview_only", op))
        {
            return Err(StoreError::NotFound);
        }
        if op == "agent.create" && preview {
            args["new_id"] = json!(format!("agent-{}", Uuid::new_v4().simple()));
        }
        if let Some(target) = args["target"].as_str()
            && (op.starts_with("agent.")
                || matches!(op, "session.create" | "session.list")
                || op.starts_with("capability."))
            && !contains(&entry, "agents", target)
        {
            let catalog = self.catalog.as_ref().ok_or(StoreError::NotFound)?;
            let id = if target == "self" {
                caller
                    .filter(|v| contains(&entry, "agents", v))
                    .map(str::to_owned)
            } else {
                let mut matching = entry["agents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|id| {
                        catalog
                            .get_agent(owner, false, id)
                            .is_ok_and(|a| a["name"] == target)
                    });
                matching
                    .next()
                    .filter(|_| matching.next().is_none())
                    .map(str::to_owned)
            };
            args["target"] = json!(id.ok_or(StoreError::NotFound)?);
        }
        // Don't expose a preview for a deletion of one's own definition.
        if matches!(op, "agent.update" | "agent.delete" | "agent.restore")
            && caller == args["target"].as_str()
        {
            return Err(StoreError::NotFound);
        }
        if action == "track"
            && let Some(reference) = args["operation_id"].as_str()
        {
            let bound = json!([scope, reference]).to_string();
            let value = replay(c, owner, "oi.operation", Some(&bound), &json!(scope))?
                .ok_or(StoreError::NotFound)?;
            let record: Value = serde_json::from_str(&value)?;
            match record["op"].as_str() {
                Some("runtime.refresh") => {
                    return refresh_result(c, &entry, record["receipt"].clone());
                }
                Some("agent.dispatch" | "session.dispatch") => {}
                _ => return Ok(record["receipt"].clone()),
            }
        }
        let result = if preview || applies {
            let change = |dry: bool| match op {
                "session.create" | "session.update" => {
                    self.manage_session(c, &entry, op, &args, &key, max_rounds, dry)
                }
                _ => self
                    .catalog
                    .as_ref()
                    .ok_or(StoreError::NotFound)?
                    .remote_action(c, &entry, op, &args, caller, e.field("request_id"), dry)
                    .map_err(from_catalog),
            };
            let mut assessment = change(true)?;
            if preview {
                if assessment["status"] == "needs_input" {
                    return Ok(assessment);
                }
                let reference = id("plan");
                let expires = now(c)? + 900;
                let data = json!({"args":args,"expires":expires,"revision":assessment["revision"],"digest":fingerprint(&assessment)});
                // Other request namespaces store opaque IDs in resource. Guard
                // JSON extraction even if a SQL planner reorders the predicates.
                c.execute(
                    "DELETE FROM requests WHERE owner=? AND op='oi.plan'
                     AND CASE WHEN op='oi.plan' THEN CAST(json_extract(resource,'$.expires') AS INTEGER) END < ?",
                    params![owner, now(c)?],
                )?;
                remember(
                    c,
                    owner,
                    "oi.plan",
                    Some(&reference),
                    &binding,
                    &data.to_string(),
                )?;
                assessment.as_object_mut().unwrap().remove("_candidate");
                assessment["plan_ref"] = json!(reference);
                assessment["status"] = json!("ready");
                assessment["expires_at"] = json!(expires);
                assessment["operation"] = json!(op);
                return Ok(assessment);
            }
            if plan["digest"] != fingerprint(&assessment) {
                return Err(StoreError::Conflict("plan changed".into()));
            }
            let mut result = change(false)?;
            if op == "agent.create" && entry["allow_created_agents"] == true {
                c.execute("INSERT INTO oi_management_grants(owner,scope,agent) VALUES(?,?,?) ON CONFLICT DO NOTHING",params![owner,scope,field(&result,"id")?])?;
            }
            result["operation_id"] = json!(plan_ref);
            result["status"] = json!("completed");
            remember(
                c,
                owner,
                "oi.applied",
                plan_ref,
                &binding,
                &result.to_string(),
            )?;
            c.execute(
                "DELETE FROM requests WHERE owner=? AND op='oi.plan' AND key=?",
                params![owner, plan_ref.unwrap()],
            )?;
            result
        } else {
            match op {
                "agent.dispatch" => {
                    field(p, "decision_id")?;
                    if !fixed {
                        if !contains(&entry, "agents", field(&args, "target")?) {
                            return Err(StoreError::NotFound);
                        }
                        entry["agent_id"] = args["target"].clone();
                    }
                    let delivery = self.deliver_invocation(c, e, &entry, max_rounds)?;
                    json!({"status":"accepted","operation_id":delivery["id"],"delivery_id":delivery["id"]})
                }
                "capability.acquire" => self.external_request(c, owner, &args, &scope)?,
                "runtime.refresh" => queue_refresh(c, &entry, &args)?,
                "runtime.docs" => self
                    .catalog
                    .as_ref()
                    .ok_or(StoreError::NotFound)?
                    .management_guide(&args)
                    .map_err(from_catalog)?,
                "session.list" | "session.read" | "session.dispatch" | "run.read" | "run.list"
                | "run.control" | "run.events" => {
                    self.manage_session(c, &entry, op, &args, &key, max_rounds, false)?
                }
                _ => self
                    .catalog
                    .as_ref()
                    .ok_or(StoreError::NotFound)?
                    .remote_action(c, &entry, op, &args, caller, e.field("request_id"), false)
                    .map_err(from_catalog)?,
            }
        };
        if mutation {
            if let Some(reference) = result["operation_id"].as_str() {
                let bound = json!([scope, reference]).to_string();
                remember(
                    c,
                    owner,
                    "oi.operation",
                    Some(&bound),
                    &json!(scope),
                    &json!({"op":op,"receipt":result}).to_string(),
                )?;
            }
            remember(
                c,
                owner,
                "oi.manage",
                Some(&key),
                &digest,
                &result.to_string(),
            )?;
        }
        Ok(result)
    }
}

fn fingerprint(value: &Value) -> Value {
    json!(format!("{:x}", Sha256::digest(value.to_string())))
}

// Queue the refresh in the same transaction as the SDK receipt. Discovery
// contacts OIS only after commit; the token fences overlapping deployments.
fn queue_refresh(c: &Connection, entry: &Value, args: &Value) -> Result<Value> {
    let mut targets = BTreeSet::new();
    let operation = id("refresh");
    for id in entry["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if args["target"]
            .as_str()
            .is_some_and(|requested| requested != id)
        {
            continue;
        }
        let doc: Option<String> = c.query_row(
            "SELECT v.document FROM catalog_current a JOIN catalog_versions v USING(kind,id,rev)
             WHERE a.kind='plugin' AND a.id=?",
            [id], |row| row.get(0),
        ).optional()?;
        let Some(doc) = doc else { continue };
        let plugin: Value = serde_json::from_str(&doc)?;
        if plugin["package"] != "internal-tools" || plugin["enabled"] != true {
            continue;
        }
        c.execute(
            "INSERT INTO oi_refresh_tasks(instance,token,ready_at) VALUES(?,?,0)
            ON CONFLICT(instance) DO UPDATE SET token=excluded.token,ready_at=0",
            params![id, operation],
        )?;
        targets.insert(id);
    }
    if targets.is_empty() {
        return Err(StoreError::NotFound);
    }
    Ok(json!({"accepted":true,"status":"accepted","operation_id":operation,"instances":targets}))
}
fn refresh_result(c: &Connection, entry: &Value, mut receipt: Value) -> Result<Value> {
    let token = field(&receipt, "operation_id")?;
    let mut results = json!({});
    let mut pending = false;
    let mut ok = true;
    for instance in receipt["instances"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !contains(entry, "plugins", instance) {
            return Err(StoreError::NotFound);
        }
        let key = json!([token, instance]).to_string();
        let status = if let Some(status) = replay(c, "", "oi.refresh", Some(&key), &Value::Null)? {
            status
        } else if c.query_row(
            "SELECT EXISTS(SELECT 1 FROM oi_refresh_tasks WHERE instance=? AND token=?)",
            params![instance, token],
            |r| r.get::<_, bool>(0),
        )? {
            pending = true;
            "pending".into()
        } else {
            "superseded".into()
        };
        ok &= status == "completed";
        results[instance] = json!(status);
    }
    receipt["status"] = json!(if pending {
        "pending"
    } else if ok {
        "completed"
    } else {
        "failed"
    });
    receipt["results"] = results;
    Ok(receipt)
}
pub(super) fn start_refresh(app: App) {
    tokio::spawn(async move {
        loop {
            let pending = app.db.read(|c| {
                let row = c
                    .query_row(
                        "SELECT instance,token FROM oi_refresh_tasks
                     WHERE ready_at<=? ORDER BY ready_at,instance LIMIT 1",
                        [now(c)?],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()?;
                Ok(row)
            });
            if let Ok(Some((instance, token))) = pending {
                let leased = app.db.tx(|c| {
                    let at = now(c)?;
                    let affected = c.execute(
                        "UPDATE oi_refresh_tasks SET ready_at=?
                         WHERE instance=? AND token=? AND ready_at<=?",
                        params![at + 120, instance, token, at],
                    )?;
                    Ok(affected == 1)
                });
                if matches!(leased, Ok(true)) {
                    let success = app.catalog.refresh_oi(&instance).await.is_ok();
                    let _ = app.db.tx(|c| {
                        remember(
                            c,
                            "",
                            "oi.refresh",
                            Some(&json!([token, instance]).to_string()),
                            &Value::Null,
                            if success { "completed" } else { "failed" },
                        )?;
                        Ok(c.execute(
                            "DELETE FROM oi_refresh_tasks WHERE instance=? AND token=?",
                            params![instance, token],
                        )?)
                    });
                    continue;
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}
