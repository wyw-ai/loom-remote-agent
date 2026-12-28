//! A single private, replaceable observation scoped to a live Run's own
//! opted-in event. Publishing never schedules work or edits the transcript.
use super::*;

const SLOT: &str = "host_observation";

fn clock_ms(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        if c.is_postgres() {
            "SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint"
        } else {
            "SELECT CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)"
        },
        [],
        |row| row.get(0),
    )?)
}

fn eligible(run: &Value) -> bool {
    let e = &run["input"];
    e["host_observation_gate"] == true
        && e["source"] == "user"
        && e["type"].as_str().is_some_and(|s| s.starts_with("one."))
        && e["host_context"]["data"].is_object()
        && run["inputs"]
            .as_array()
            .is_some_and(|items| items.len() == 1 && items[0]["id"] == e["id"])
        && matches!(
            run["status"].as_str(),
            Some("running" | "queued" | "waiting")
        )
        && !run["context_branch"].is_object()
        && !run["context_wait"].is_object()
}

fn slot(c: &Connection, run: &Value) -> Result<Option<Value>> {
    match load(c, field(run, "owner")?, SLOT, field(run, "id")?) {
        Ok(v) => Ok(Some(v)),
        Err(StoreError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

fn visible(run: &Value, state: &Value, now: i64) -> bool {
    state["expires_at_ms"].as_i64().is_some_and(|t| t > now)
        && state["body"]["revision"].as_u64()
            > run["host_observation_receipt"]["observed_revision"].as_u64()
        && state["body"]["event_id"] == run["input"]["id"]
}

fn validate(body: &Value) -> Result<Option<i64>> {
    let invalid = || StoreError::Invalid("invalid host observation".into());
    if body.as_object().is_none_or(|obj| {
        obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "event_id" | "session_id" | "agent_id" | "revision" | "ttl_ms" | "observation"
            )
        })
    }) || body["revision"].as_u64().unwrap_or_default() == 0
    {
        return Err(invalid());
    }
    match body.get("observation") {
        Some(Value::Null) if body.get("ttl_ms").is_none() => Ok(None),
        Some(Value::Object(data))
            if !data.is_empty() && body["observation"].to_string().len() <= 8192 =>
        {
            let ttl = body["ttl_ms"]
                .as_i64()
                .filter(|v| (1..=3_600_000).contains(v))
                .ok_or_else(invalid)?;
            Ok(Some(ttl))
        }
        _ => Err(invalid()),
    }
}

impl Store {
    pub(crate) fn publish_observation(
        &self,
        owner: &str,
        rid: &str,
        body: &Value,
    ) -> Result<Value> {
        let ttl = validate(body)?;
        let event = field(body, "event_id")?;
        let agent = field(body, "agent_id")?;
        let sid = field(body, "session_id")?;
        self.tx(|c| {
            let run = load(c, owner, "run", rid)?;
            if !eligible(&run)
                || run["input"]["id"] != event
                || run["agent_id"] != agent
                || run["session_id"] != sid
            {
                return Err(StoreError::Conflict(
                    "inactive host observation binding".into(),
                ));
            }
            matter::ensure_current(c, owner, sid)?;
            let now = clock_ms(c)?;
            let expiry = ttl.map(|v| now + v);
            let state = match slot(c, &run)? {
                Some(old) if old["body"] == *body => old,
                Some(mut old) if old["body"]["revision"].as_u64() < body["revision"].as_u64() => {
                    old["body"] = body.clone();
                    old["expires_at_ms"] = json!(expiry);
                    save(c, SLOT, &old)?;
                    old
                }
                Some(_) => {
                    return Err(StoreError::Conflict(
                        "observation revision already used".into(),
                    ));
                }
                None => create(
                    c, owner, SLOT, rid, Some(rid),
                    json!({"body":body,"expires_at_ms":expiry}),
                )?,
            };
            Ok(json!({"owner":owner,"run_id":rid,"session_id":sid,"agent_id":agent,"event_id":event,
                "revision":body["revision"],"expires_at_ms":state["expires_at_ms"],"active":visible(&run,&state,now)}))
        })
    }
}

pub(super) fn close(c: &Connection, run: &Value) -> Result<()> {
    if run["input"]["host_observation_gate"] == true && delivery::terminal(&run["status"]) {
        c.execute(
            "DELETE FROM objects WHERE kind=? AND id=? AND owner=?",
            params![SLOT, field(run, "id")?, field(run, "owner")?],
        )?;
    }
    Ok(())
}

/// An in-flight request keeps exactly the material admitted at its start.
/// Retries, including after a worker crash, re-open against the current slot.
pub(super) struct Presentation {
    pub index: usize,
    pub content: Value,
    revision: Value,
    used: usize,
}

pub(super) fn sample(c: &Connection, run: &Value, cid: &str) -> Result<Option<Presentation>> {
    if !eligible(run) {
        return Ok(None);
    }
    let Some(state) = slot(c, run)? else {
        return Ok(None);
    };
    if !visible(run, &state, clock_ms(c)?) {
        return Ok(None);
    }
    let owner = field(run, "owner")?;
    matter::ensure_current(c, owner, field(run, "session_id")?)?;
    let call = load(c, owner, "model_call", cid)?;
    let ctx = &call["ctx_snapshot"];
    let projection = &ctx["host_projection"];
    if !matches!(
        call["reason"].as_str(),
        Some("input" | "tool_result" | "goal")
    ) || projection["source_event_id"] != run["input"]["id"]
    {
        return Ok(None);
    }
    let (Some(limit), Some(used), Some(index)) = (
        ctx["limit_bytes"].as_u64(),
        ctx["used_bytes"].as_u64(),
        projection["message_index"].as_u64(),
    ) else {
        return Ok(None);
    };
    let index = index as usize;
    let msg = &call["messages"][index];
    if msg["role"] != "tool"
        || msg["source"] != "host_context"
        || msg["source_event_id"] != run["input"]["id"]
    {
        return Ok(None);
    }
    let mut status: Value = serde_json::from_str(field(msg, "content")?)?;
    let revision = state["body"]["revision"].clone();
    status["data"]["host_observation"] = json!({
        "revision":revision,"expires_at_ms":state["expires_at_ms"],"observation":state["body"]["observation"]
    });
    let content = json!(status.to_string());
    let used = used as usize + content.to_string().len() - msg["content"].to_string().len();
    // The observation must fit after compaction, never evict the original task.
    if used > limit as usize || !visible(run, &state, clock_ms(c)?) {
        return Ok(None);
    }
    Ok(Some(Presentation {
        index,
        content,
        revision,
        used,
    }))
}

impl Presentation {
    /// Fold the observation into the accepted evidence only. The pending
    /// request stays clean, so a restart cannot replay expired material.
    pub(super) fn record(&self, c: &Connection, work: &Work, cid: &str) -> Result<()> {
        let mut run = work::run_for_lease(c, work)?;
        let mut call = load(c, field(&run, "owner")?, "model_call", cid)?;
        call["messages"][self.index]["content"] = self.content.clone();
        call["ctx_snapshot"]["used_bytes"] = json!(self.used);
        call["ctx_snapshot"]["host_projection"]["observation_revision"] = self.revision.clone();
        run["host_observation_receipt"] = json!({"session_id":run["session_id"],
            "event_id":call["ctx_snapshot"]["host_projection"]["source_event_id"],
            "observed_revision":self.revision,"model_call_id":cid});
        save(c, "model_call", &call)?;
        save(c, "run", &run)
    }
}
