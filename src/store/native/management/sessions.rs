//! Session, Run and Event access over OI. Never export private Run snapshots,
//! provider messages, ToolCall inputs, or raw Event bodies from a list query.
use super::*;

const SESSION_FIELDS: &[&str] = &[
    "id",
    "session_id",
    "agent_id",
    "title",
    "created_at",
    "revision",
];
fn project(doc: &Value, fields: &[&str]) -> Value {
    let mut out = json!({});
    for key in fields {
        if let Some(v) = doc.get(*key) {
            out[*key] = v.clone();
        }
    }
    crate::catalog::redact(&mut out);
    out
}

fn session_revision(doc: &Value) -> String {
    let identity = json!([
        doc["id"],
        doc["agent_id"],
        doc["owner"],
        doc["created_at"],
        doc["title"]
    ]);
    format!("s-{:x}", Sha256::digest(identity.to_string()))
}
pub(crate) fn session_doc(doc: &Value) -> Value {
    let mut result = doc.clone();
    result["revision"] = session_revision(doc).into();
    result
}

fn check_target(entry: &Value, id: &str) -> Result<()> {
    if contains(entry, "agents", id) {
        Ok(())
    } else {
        Err(StoreError::NotFound)
    }
}
fn session_in(c: &Connection, entry: &Value, id: &str) -> Result<Value> {
    let doc = load(c, field(entry, "owner")?, "session", id)?;
    check_target(entry, field(&doc, "agent_id")?)?;
    if let Some(allowed) = entry.get("local_sessions") {
        let visible = if allowed.is_null() {
            doc["chat_route"] != true && doc["work_session"] != true
        } else {
            contains(entry, "local_sessions", id)
        };
        if !visible {
            return Err(StoreError::NotFound);
        }
    }
    Ok(doc)
}
fn run_in(c: &Connection, entry: &Value, id: &str) -> Result<Value> {
    let run = load(c, field(entry, "owner")?, "run", id)?;
    let session = session_in(c, entry, field(&run, "session_id")?)?;
    if session["agent_id"] != run["agent_id"] {
        return Err(StoreError::NotFound);
    }
    Ok(run)
}
impl Store {
    pub(crate) fn rename_session_in(
        c: &Connection,
        owner: &str,
        sid: &str,
        title: &str,
        expected_revision: Option<&str>,
    ) -> Result<Value> {
        crate::store::matter::forks::ensure_independent(c, owner, sid)?;
        let mut session = load(c, owner, "session", sid)?;
        if expected_revision.is_some_and(|r| r != session_revision(&session)) {
            return Err(StoreError::Conflict(
                "Session revision changed; reload and retry".into(),
            ));
        }
        if session["title"] != title {
            session["title"] = title.into();
            save(c, "session", &session)?;
        }
        Ok(session)
    }

    // Local calls use the same transaction and resource checks as an OI publication.
    // The engine resolves the authorized Agent IDs and approved plan on the server.
    pub(crate) fn local_session_action(
        &self,
        owner: &str,
        agents: &Value,
        ordinary: Option<&Value>,
        action: &str,
        args: &Value,
        key: &str,
        max_rounds: Option<u64>,
    ) -> Result<Value> {
        let op = contract::operation(action, args)?;
        let mut entry = json!({"owner":owner,"agents":agents,"principal":"local"});
        self.tx(|c| {
            // A conversation serving a Matter may inspect only its own
            // occasion. Plain Sessions cannot open private routed threads.
            // Explicit management grants retain their delegated scope.
            if let Some(run) = ordinary {
                let sid = field(run, "session_id")?;
                entry["local_sessions"] = if matter::current(c, owner, sid)?.is_some() {
                    let mut ids = vec![json!(sid)];
                    for m in matter::workflow::candidates(c, owner, field(run, "agent_id")?, sid)? {
                        ids.push(m["session_id"].clone());
                    }
                    Value::Array(ids)
                } else {
                    Value::Null
                };
            }
            let mutation = matches!(action, "apply" | "control" | "dispatch");
            let request = json!([action, args]);
            if mutation
                && let Some(result) = replay(c, owner, "local.session", Some(key), &request)?
            {
                return Ok(serde_json::from_str(&result)?);
            }
            let result =
                self.manage_session(c, &entry, op, args, key, max_rounds, action == "preview")?;
            if mutation {
                remember(
                    c,
                    owner,
                    "local.session",
                    Some(key),
                    &request,
                    &result.to_string(),
                )?;
            }
            Ok(result)
        })
    }

    pub(super) fn manage_session(
        &self,
        c: &Connection,
        entry: &Value,
        action: &str,
        args: &Value,
        key: &str,
        max_rounds: Option<u64>,
        preview: bool,
    ) -> Result<Value> {
        let owner = field(entry, "owner")?;
        let mut input = args.clone();
        if let Some(target) = args.get("target") {
            let key = match action {
                "session.create" | "session.list" => "agent_id",
                "session.read" | "session.update" => "session_id",
                "run.read" => "run_id",
                _ => return Err(invalid("invalid target")),
            };
            input[key] = target.clone();
        }
        if let Some(id) = args["operation_id"].as_str() {
            if action != "run.read" || args.get("run_id").is_some() {
                return Err(invalid("supply a single operation_id or run_id"));
            }
            let delivery = crate::store::matter::workflow::reply_delivery(
                c,
                owner,
                load(c, owner, "delivery", id)?,
            )?;
            if delivery["status"] == "queued" {
                let session = session_in(c, entry, field(&delivery, "session_id")?)?;
                return Ok(
                    json!({"operation_id":id,"agent_id":session["agent_id"],"status":"queued"}),
                );
            }
            input["run_id"] = delivery["run_id"].clone();
        }
        let args = &input;
        match action {
            "session.list" | "run.list" | "run.events" => page(c, entry, action, args),
            "session.read" => Ok(project(
                &session_doc(&session_in(c, entry, field(args, "session_id")?)?),
                SESSION_FIELDS,
            )),
            "session.create" | "session.update" => {
                let (before, agent) = if action == "session.create" {
                    check_target(entry, field(args, "agent_id")?)?;
                    (None, args["agent_id"].clone())
                } else {
                    let old = session_in(c, entry, field(args, "session_id")?)?;
                    let aid = old["agent_id"].clone();
                    (Some(old), aid)
                };
                let mut next = args.get("desired").cloned().unwrap_or_else(|| json!({}));
                if !next.as_object().is_some_and(|map| {
                    map.iter().all(|(k, v)| k == "title" && v.is_string())
                        && (before.is_none() || map.contains_key("title"))
                }) {
                    return Err(invalid("Session changes only accept a text title"));
                }
                let catalog = self.catalog.as_ref().ok_or(StoreError::NotFound)?;
                let snapshot = catalog
                    .get_agent(owner, false, agent.as_str().ok_or(StoreError::NotFound)?)
                    .map_err(from_catalog)?;
                if preview {
                    return Ok(
                        json!({"agent_id":agent, "revision":before.as_ref().map(session_revision), "changes":next,"agent_revision":snapshot["revision"]}),
                    );
                }
                let session = if before.is_some() {
                    Self::rename_session_in(
                        c,
                        owner,
                        field(args, "session_id")?,
                        next["title"].as_str().unwrap(),
                        Some(field(args, "expected_revision")?),
                    )?
                } else {
                    next["agent_id"] = agent;
                    create_session_in(c, owner, next)?
                };
                let view = project(&session_doc(&session), SESSION_FIELDS);
                emit(
                    c,
                    owner,
                    "session.configuration_updated",
                    json!({"session_id":view["id"],"agent_id":view["agent_id"],"revision":view["revision"],"previous_revision":args["expected_revision"],"principal":entry["principal"],"request":key}),
                )?;
                Ok(view)
            }
            "run.read" => {
                let run = run_in(c, entry, field(args, "run_id")?)?;
                Ok(project(
                    &run,
                    &[
                        "id",
                        "run_id",
                        "session_id",
                        "agent_id",
                        "status",
                        "created_at",
                        "finished_us",
                        "result",
                        "output",
                        "error",
                        "delivery_status",
                    ],
                ))
            }
            "run.control" => {
                let rid = field(args, "run_id")?;
                let run = run_in(c, entry, rid)?;
                let sid = field(&run, "session_id")?;
                let body = match field(args, "operation")? {
                    "stop" => {
                        let mut v = json!({"action":"stop","run_id":rid});
                        if let Some(reason) = args.get("input") {
                            v["reason"] = reason.clone();
                        }
                        v
                    }
                    "continue" if args.get("input").is_none() => {
                        json!({"action":"continue","expected_previous_run_id":rid})
                    }
                    _ => return Err(invalid("unsupported control")),
                };
                self.control_session_in(c, owner, sid, &body, key, max_rounds)
            }
            "session.dispatch" => {
                let sid = field(args, "session_id")?;
                let session = session_in(c, entry, sid)?;
                let event = emit(
                    c,
                    owner,
                    "oi.message",
                    json!({"session_id":sid,"agent_id":session["agent_id"],"content":args["content"],"principal":entry["principal"]}),
                )?;
                let delivery =
                    self.deliver_to_session(c, &event, json!({"session_id":sid}), key, max_rounds)?;
                let mut receipt =
                    project(&delivery, &["session_id", "event_id", "run_id", "received"]);
                receipt["delivery_id"] = delivery["id"].clone();
                receipt["operation_id"] = delivery["id"].clone();
                receipt["status"] = json!("accepted");
                Ok(receipt)
            }
            _ => Err(StoreError::NotFound),
        }
    }
}

// Project metadata before iterating. Agent IDs on public events are untrusted;
// events are selected only through their host-owned Run or Session relation.
fn page(c: &Connection, entry: &Value, action: &str, args: &Value) -> Result<Value> {
    let owner = field(entry, "owner")?;
    if let Some(aid) = args["agent_id"].as_str() {
        check_target(entry, aid)?;
    }
    if let Some(sid) = args["session_id"].as_str() {
        session_in(c, entry, sid)?;
    }
    if let Some(rid) = args["run_id"].as_str() {
        run_in(c, entry, rid)?;
    }
    let cursor = args["cursor"]
        .as_str()
        .unwrap_or("0")
        .parse::<i64>()
        .ok()
        .filter(|i| *i >= 0)
        .ok_or_else(|| invalid("invalid cursor"))?;
    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
    let agents = match args.get("agent_id") {
        Some(aid) => json!([aid]),
        None => entry
            .get("agents")
            .filter(|ids| ids.is_array())
            .cloned()
            .unwrap_or(json!([])),
    };
    // Filter before the limit, so sparsely authorized readers neither walk
    // the owner's entire history in memory nor paginate inaccessible rows.
    let (kind, projection, agent, joins, filters) = match action {
        "session.list" => ("session", "o.doc", "o.doc->>'agent_id'", "", ""),
        "run.list" => (
            "run",
            "json_object('id',o.id,'run_id',o.id,'session_id',o.parent,'agent_id',o.doc->>'agent_id','status',o.doc->>'status','created_at',o.doc->>'created_at')",
            "o.doc->>'agent_id'",
            "",
            "AND (f.sid IS NULL OR o.parent=f.sid) AND (f.rid IS NULL OR o.id=f.rid) AND (f.state IS NULL OR o.doc->>'status'=f.state)",
        ),
        "run.events" => (
            "event",
            "json_object('id',o.id,'event_id',o.id,'type',o.doc->>'type','agent_id',coalesce(s.doc->>'agent_id',o.doc->>'agent_id'),'session_id',s.id,'run_id',r.id,'created_at',o.doc->>'created_at')",
            "coalesce(s.doc->>'agent_id',o.doc->>'agent_id')",
            "LEFT JOIN objects r ON r.kind='run' AND r.id=o.doc->>'run_id' AND r.owner=o.owner
             LEFT JOIN objects s ON s.kind='session' AND s.id=coalesce(r.parent,o.doc->>'session_id') AND s.owner=o.owner",
            "AND o.doc->>'source'='loom'
             AND (o.doc->>'run_id' IS NULL OR r.id IS NOT NULL)
             AND (o.doc->>'session_id' IS NULL OR s.id=o.doc->>'session_id')
             AND (f.sid IS NULL OR s.id=f.sid) AND (f.rid IS NULL OR r.id=f.rid)",
        ),
        _ => return Err(StoreError::NotFound),
    };
    let session = match kind {
        "session" => "o.id",
        "run" => "o.parent",
        _ => "s.id",
    };
    let scope = match entry.get("local_sessions") {
        None => String::new(),
        Some(Value::Null) => format!(
            "AND NOT EXISTS (SELECT 1 FROM objects priv WHERE priv.owner=o.owner AND priv.kind='session'
                AND priv.id={session} AND (CAST(json_extract(priv.doc,'$.work_session') AS TEXT) IN ('1','true')
                OR CAST(json_extract(priv.doc,'$.chat_route') AS TEXT) IN ('1','true')))"
        ),
        Some(_) => format!("AND {session} IN (SELECT value FROM allowed)"),
    };
    let sql = format!(
        "WITH f AS (SELECT nullif(?,'') AS sid,nullif(?,'') AS rid,nullif(?,'') AS state),
         allowed AS (SELECT value FROM json_each(?))
         SELECT o.seq,{projection} FROM objects o {joins} CROSS JOIN f
         WHERE o.owner=? AND o.kind=? AND o.seq>? AND {agent} IN (SELECT value FROM json_each(?))
         {scope} {filters} ORDER BY o.seq LIMIT ?"
    );
    let filter = |key: &str| args[key].as_str().unwrap_or_default();
    let stmt = c.prepare(&sql)?;
    let mut items = Vec::new();
    let mut pos = cursor;
    let rows = stmt.query_map(
        params![
            filter("session_id"),
            filter("run_id"),
            filter("status"),
            entry["local_sessions"]
                .as_array()
                .map_or_else(|| "[]".to_owned(), |_| entry["local_sessions"].to_string()),
            owner,
            kind,
            cursor,
            agents.to_string(),
            (limit + 1) as i64
        ],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    )?;
    for item in rows {
        let (seq, raw) = item?;
        if items.len() == limit {
            return Ok(json!({"items":items,"next_cursor":pos.to_string()}));
        }
        let doc: Value = serde_json::from_str(&raw)?;
        items.push(if kind == "session" {
            project(&session_doc(&doc), SESSION_FIELDS)
        } else {
            doc
        });
        pos = seq;
    }
    Ok(json!({"items":items,"next_cursor":null}))
}
