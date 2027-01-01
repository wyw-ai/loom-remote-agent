//! Follow a remote operation without keeping a model Run alive. Only a
//! completed, bound OI invocation can create a watch. The remote app never
//! receives an RA callback address or chooses a Session to resume.
use super::*;
use crate::{App, catalog::ToolScope};
use futures_util::{StreamExt, stream};

#[cfg(test)]
mod tests;

pub(crate) const COMPLETION: &str = "external.operation_finished";

fn valid_id(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        (1..=160).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
    })
}

/// The public event and any externalized Note metadata contain an allowlist
/// projection only. Neither textual content nor arbitrary routing fields pass.
pub(crate) fn public_receipt(result: &Value) -> Option<Value> {
    let data = result
        .get("note_ref")
        .and_then(|_| result.get("operation_receipt"))
        .or_else(|| result.get("structuredContent"))
        .unwrap_or(result);
    let follow = data.get("follow_up")?;
    if !follow.is_object() || data.get("operation_id").is_none() {
        return None;
    }
    let op = &data["operation_id"];
    if result["isError"] == true
        || !valid_id(op)
        || !matches!(data["status"].as_str(), Some("waiting" | "running"))
        || *follow != json!({"action":"get_operation","operation_id":op})
    {
        return Some(json!({"invalid_follow_up":true}));
    }
    Some(json!({"operation_id":op,"status":data["status"],"follow_up":follow}))
}

fn query_for<'a>(call: &Value, directory: &'a Value) -> Option<&'a Value> {
    let tools = directory.as_array()?;
    let issuer = tools
        .iter()
        .find(|t| t["id"] == call["tool_id"] && t["source"] == "oi")?;
    let b = &issuer["binding"];
    if !b["instance_ref"].is_string()
        || !issuer["instance"].is_string()
        || b["member"] == "get_operation"
        || b["transport"] != "http"
        || call["binding"] != *b
        || call["binding_revision"] != issuer["revision"]
        || !call["oi_call_id"].is_string()
        || call["status"] != "completed"
    {
        return None;
    }
    let mut candidates = tools.iter().filter(|t| {
        let query = &t["binding"];
        t["source"] == "oi"
            && t["instance"] == issuer["instance"]
            && t["settings_revision"] == issuer["settings_revision"]
            && query["instance_ref"] == b["instance_ref"]
            && query["instance_peer"] == b["instance_peer"]
            && query["source"]["app"] == b["source"]["app"]
            && query["source"]["channel"] == b["source"]["channel"]
            && query["transport"] == "http"
            && query["member"] == "get_operation"
            && query["source"]["action"] == "get_operation"
    });
    let query = candidates.next()?;
    candidates.next().is_none().then_some(query)
}

pub(super) fn register(
    c: &Connection,
    owner: &str,
    run: &Value,
    call: &Value,
    directory: &Value,
    summary: &Value,
) -> Result<()> {
    let Some(op) = summary["operation_id"].as_str() else {
        return Ok(());
    };
    let Some(query) = query_for(call, directory) else {
        return Ok(());
    };
    if run["owner"] != owner
        || run["id"] != call["run_id"]
        || run["session_id"] != call["session_id"]
        || run["context_branch"].is_object()
        || run["input"]["host_turn_scope"].is_object()
    {
        return Ok(());
    }
    let connection = field(query, "instance")?;
    let instance = field(&query["binding"], "instance_ref")?;
    let watch = id("watch");
    let doc = json!({
        "id":watch,"owner":owner,"operation_id":op,"connection":connection,"instance":instance,
        "agent_id":run["agent_id"],"session_id":run["session_id"],"run_id":run["id"],
        "call_id":call["id"],"parent_id":call["parent_id"],"query_id":query["id"],
        "revision":query["revision"],"settings_revision":query["settings_revision"],
        "capability_ref":query["capability_ref"],
        "agent_config_revision":query["agent_config_revision"]
    });
    c.execute("INSERT INTO operation_watches(owner,connection,instance,operation,id,due,doc)
        VALUES(?,?,?,?,?,unixepoch(),?) ON CONFLICT(owner,connection,instance,operation) DO NOTHING",
        params![owner,connection,instance,op,watch,doc.to_string()])?;
    Ok(())
}

pub(super) fn has_watch(c: &Connection, owner: &str, parent: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM operation_watches
        WHERE owner=? AND json_extract(doc,'$.parent_id')=?)",
        params![owner, parent],
        |r| r.get(0),
    )?)
}

// Preserve the immutable initiating Run while moving the wake address.
// Invalidate any in-flight query: the replacement Session may have different grants.
pub(super) fn handoff(
    c: &Connection,
    owner: &str,
    agent: &str,
    old: &str,
    next: &str,
) -> Result<()> {
    let watches = fetch_many(
        c,
        "SELECT doc FROM operation_watches WHERE owner=? AND due IS NOT NULL
        AND json_extract(doc,'$.session_id')=? AND json_extract(doc,'$.agent_id')=?",
        [owner, old, agent],
    )?;
    for mut w in watches {
        let prev = w.to_string();
        if w.get("origin_session_id").is_none() {
            w["origin_session_id"] = json!(old)
        }
        w["session_id"] = json!(next);
        if c.execute("UPDATE operation_watches SET doc=?,lease=NULL,due=unixepoch() WHERE id=? AND doc=? AND due IS NOT NULL",
            params![w.to_string(),field(&w,"id")?,prev])?!=1{
            return Err(StoreError::Conflict("operation changed during handoff".into()))
        }
    }
    Ok(())
}
fn authorized(app: &App, watch: &Value) -> Option<Value> {
    let owner = watch["owner"].as_str()?;
    let agent = app
        .catalog
        .get_agent(owner, false, watch["agent_id"].as_str()?)
        .ok()?;
    let session = app
        .db
        .get(owner, "session", watch["session_id"].as_str()?)
        .ok()?;
    if session["agent_id"] != watch["agent_id"] {
        return None;
    }
    // Preview with the current Session rather than reusing an expired grant
    // from the initiating Run. execute_tracked checks authorization again.
    let tools = app
        .catalog
        .preview_selection(&agent, Some(&session), &json!({}))
        .ok()?;
    let query = tools.as_array()?.iter().find(|t| {
        t["source"] == "oi"
            && t["id"] == watch["query_id"]
            && t["instance"] == watch["connection"]
            && t["binding"]["instance_ref"] == watch["instance"]
            && t["binding"]["member"] == "get_operation"
            && t["capability_ref"] == watch["capability_ref"]
            && t["revision"] == watch["revision"]
            && t["settings_revision"] == watch["settings_revision"]
            && t["agent_config_revision"] == watch["agent_config_revision"]
    })?;
    if query["requires_approval"] == true || query["approval"] == "required" {
        return None;
    }
    Some(query.clone())
}

fn outcome<'a>(watch: &Value, reply: &'a Value) -> Option<&'a str> {
    let data = &reply["structuredContent"];
    if reply["isError"] != false || data["operation_id"] != watch["operation_id"] {
        return None;
    }
    data["status"].as_str().filter(|v| {
        matches!(
            *v,
            "waiting" | "running" | "succeeded" | "failed" | "expired" | "cancelled"
        )
    })
}

impl Store {
    /// Lightweight polling for an open conversation while no model is active.
    pub(crate) fn operation_state(&self, owner: &str, sid: &str) -> Result<Value> {
        self.read(|c| {
            let (pending, last_run, unavailable): (i64, Option<String>, bool) = c.query_row(
                "SELECT (SELECT COUNT(*) FROM operation_watches WHERE owner=? AND due IS NOT NULL
                  AND json_extract(doc,'$.session_id')=?),
                (SELECT id FROM objects WHERE owner=? AND kind='run' AND parent=? ORDER BY seq DESC LIMIT 1),
                EXISTS(SELECT 1 FROM operation_watches WHERE owner=? AND due IS NOT NULL
                  AND json_extract(doc,'$.session_id')=? AND json_extract(doc,'$.retry') IS NOT NULL)
                FROM objects WHERE owner=? AND kind='session' AND id=?",
                params![owner, sid, owner, sid, owner, sid, owner, sid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional()?.ok_or(StoreError::NotFound)?;
            Ok(json!({"pending":pending,"last_run_id":last_run,"unavailable":unavailable}))
        })
    }

    // Each read-only poll uses a distinct request ID. Reusing a previous Core
    // request ID would pin the first "waiting" receipt forever.
    fn claim_watch(&self, watch: &Value, lease: &str) -> Result<bool> {
        self.tx(|c| {
            let key = field(watch, "id")?;
            if c.execute(
                "UPDATE operation_watches SET lease=?, due=unixepoch()+120
                WHERE id=? AND due<=unixepoch() AND doc=?",
                params![lease, key, watch.to_string()],
            )? != 1
            {
                return Ok(false);
            }
            let run = load(c, field(watch, "owner")?, "run", field(watch, "run_id")?)?;
            if &run["session_id"]
                != watch
                    .get("origin_session_id")
                    .unwrap_or(&watch["session_id"])
                || run["agent_id"] != watch["agent_id"]
                || matches!(run["status"].as_str(), Some("cancelled" | "failed"))
            {
                c.execute(
                    "UPDATE operation_watches SET lease=NULL,due=NULL WHERE id=?",
                    [key],
                )?;
                return Ok(false);
            }
            if run["status"] != "completed" {
                c.execute(
                    "UPDATE operation_watches SET lease=NULL,due=unixepoch()+5 WHERE id=?",
                    [key],
                )?;
                return Ok(false);
            }
            Ok(true)
        })
    }

    fn settle_watch(
        &self,
        watch: &Value,
        lease: &str,
        status: Option<&str>,
        max_rounds: Option<u64>,
    ) -> Result<bool> {
        self.tx(|c| {
            let key = field(watch, "id")?;
            let owner = field(watch, "owner")?;
            let sid = field(watch, "session_id")?;
            // Lock and fence the lease before considering a Delivery. A
            // competing worker or a late response can never start a second Run.
            if c.execute("UPDATE operation_watches SET lease=NULL,due=unixepoch()+5
                WHERE id=? AND lease=?", params![key, lease])? != 1 {
                return Ok(false);
            }
            let mut done = watch.clone();
            done.as_object_mut().unwrap().remove("retry");
            let Some(status) = status else {
                let delay = (watch["retry"].as_i64().unwrap_or(5) * 2).min(300);
                done["retry"] = json!(delay);
                c.execute("UPDATE operation_watches SET due=unixepoch()+?,doc=? WHERE id=?",
                    params![delay, done.to_string(), key])?;
                return Ok(false);
            };
            if matches!(status, "waiting" | "running") {
                if watch["retry"].is_number() {
                    c.execute("UPDATE operation_watches SET doc=? WHERE id=?", params![done.to_string(), key])?;
                }
                return Ok(false);
            }
            // Preserve the first terminal receipt even if a later Run is
            // still active and the remote operation expires before admission.
            done["status"] = json!(status);
            if matter::current(c,owner,sid)?.is_some_and(|m|matter::workflow::closed(&m)) || load(c, owner, "session", sid)?["agent_id"] != watch["agent_id"]
                || c.query_row("SELECT EXISTS(SELECT 1 FROM objects WHERE owner=? AND kind='run' AND parent=?
                AND json_extract(doc,'$.status') NOT IN ('completed','failed','cancelled'))",
                params![owner, sid], |r| r.get::<_, bool>(0))?
            {
                c.execute("UPDATE operation_watches SET doc=? WHERE id=?", params![done.to_string(), key])?;
                return Ok(false);
            }
            let target = json!({"session_id":sid,"agent_id":watch["agent_id"]});
            let text = format!(
                "[Host external.operation_finished] Operation {} on {} / {} ended with status {}. Recheck it with the same instance's get_operation. Follow only the original request and current authorization. Do not repeat completed steps or create a replacement operation. If unsuccessful, explain the blocker.",
                watch["operation_id"], watch["connection"], watch["instance"], status
            );
            let event = emit(c, owner, COMPLETION, json!({
                "session_id":sid,"agent_id":watch["agent_id"],"source_run_id":watch["run_id"],
                "tool_call_id":watch["call_id"],"operation_id":watch["operation_id"],
                "status":status,"content":text
            }))?;
            let delivery = self.deliver_to_session(c, &event, target, key, max_rounds)?;
            if self.catalog.is_some() {
                // Check the actual pinned selection before this transaction
                // commits, including a revocation racing the status lookup.
                let next = load(c, owner, "run", field(&delivery, "run_id")?)?;
                if !next["oi_bindings"].as_array().is_some_and(|bindings| bindings.iter().any(|pin| {
                    pin["id"] == watch["query_id"] && pin["revision"] == watch["revision"]
                        && pin["capability_ref"] == watch["capability_ref"]
                        && pin["agent_config_revision"] == watch["agent_config_revision"]
                })) {
                    return Err(StoreError::Conflict("operation binding changed during delivery".into()));
                }
            }
            done["event_id"] = event["id"].clone();
            done["wake_run_id"] = delivery["run_id"].clone();
            c.execute("UPDATE operation_watches SET due=NULL,doc=? WHERE id=?", params![done.to_string(), key])?;
            Ok(true)
        })
    }
}

async fn poll(app: &App, watch: Value) -> Result<()> {
    let lease = id("poll");
    if !app.db.claim_watch(&watch, &lease)? {
        return Ok(());
    }
    let Some(tool) = authorized(app, &watch) else {
        app.db.settle_watch(&watch, &lease, None, None)?;
        return Ok(());
    };
    if let Some(done) = watch["status"].as_str() {
        if app
            .db
            .settle_watch(&watch, &lease, Some(done), app.cfg.max_rounds)?
        {
            app.ready.notify_one();
        }
        return Ok(());
    }
    let scope = ToolScope {
        owner: field(&watch, "owner")?,
        agent: field(&watch, "agent_id")?,
        directory: &tool,
    };
    let receipt = app
        .catalog
        .execute_tracked(
            scope,
            field(&tool, "id")?,
            json!({"operation_id":watch["operation_id"]}),
            &Value::Null,
            &json!({"idempotency_key":lease}),
            &Value::Null,
        )
        .await
        .ok();
    let result = receipt
        .as_ref()
        .and_then(|r| outcome(&watch, r))
        .filter(|s| matches!(*s, "waiting" | "running") || authorized(app, &watch).is_some());
    if app
        .db
        .settle_watch(&watch, &lease, result, app.cfg.max_rounds)?
    {
        app.ready.notify_one();
    }
    Ok(())
}

pub(crate) async fn pump(app: App, draining: tokio::sync::watch::Receiver<bool>) {
    while !*draining.borrow() {
        match app.db.read(|c| {
            fetch_many(
                c,
                "SELECT doc FROM operation_watches WHERE due<=unixepoch() ORDER BY due,id LIMIT 8",
                [],
            )
        }) {
            Ok(rows) => {
                stream::iter(rows)
                    .for_each_concurrent(4, |watch| async {
                        if !*draining.borrow() && poll(&app, watch).await.is_err() {
                            eprintln!("operation follow-up deferred");
                        }
                    })
                    .await
            }
            Err(_) => eprintln!("operation watch scan deferred"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
