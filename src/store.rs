//! SQLite owns the durable records. A worker only owns a short, fenced execution lease.
use loom_core::db::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

mod access_requests;
mod chat;
mod compaction;
mod continuation;
mod delivery;
mod delivery_evidence;
mod device_updates;
mod dispatch;
mod extensions;
mod local_bus;
mod local_management;
mod login_authority;
pub(crate) mod matter;
mod models;
pub(crate) mod native;
pub(crate) mod permits;
pub(crate) use native::management_schema;
mod observation;
pub(crate) mod operation;
mod overview;
mod prompt;
mod refresh;
pub(crate) use refresh::refresh_agent_runs;
mod replies;
mod stream;
#[cfg(test)]
mod tests;
mod usage;
mod wakeup;
mod webui;
mod work;

pub(crate) use prompt::{
    DEFAULT_SYSTEM_PROMPT, backfill_agent_prompts, initialize_shared_schema, record_agent_prompt,
};

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug)]
pub enum StoreError {
    NotFound,
    Conflict(String),
    Invalid(String),
    StaleLease,
    Storage(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("resource not found"),
            Self::Conflict(s) | Self::Invalid(s) | Self::Storage(s) => f.write_str(s),
            Self::StaleLease => f.write_str("run lease expired or superseded"),
        }
    }
}
impl std::error::Error for StoreError {}
impl From<loom_core::db::Error> for StoreError {
    fn from(e: loom_core::db::Error) -> Self {
        Self::Storage(e.to_string())
    }
}
impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::Storage(e.to_string())
    }
}

#[derive(Clone)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
    instance: Arc<std::sync::OnceLock<String>>,
    // A per-process scan cursor is enough. Queue ownership and admission
    // continue to be transactional and shared across replicas.
    matter_cursor: Arc<Mutex<String>>,
    journal: loom_core::journal::Journal,
    catalog: Option<crate::catalog::Catalog>,
}

#[derive(Debug, Clone)]
pub struct Work {
    pub run: Value,
    pub token: String,
}

fn id(kind: &str) -> String {
    format!("{kind}_{}", Uuid::new_v4().simple())
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| StoreError::Invalid(format!("missing {key}")))
}
fn expect_object(v: &Value) -> Result<()> {
    if v.is_object() {
        Ok(())
    } else {
        Err(StoreError::Invalid("expected JSON object".into()))
    }
}
fn kind_name(kind: &str) -> Result<&str> {
    match kind {
        "session" | "sessions" => Ok("session"),
        "event" | "events" => Ok("event"),
        "delivery" | "deliveries" | "event-deliveries" => Ok("delivery"),
        "run" | "runs" => Ok("run"),
        "model_call" | "model-calls" | "model_calls" => Ok("model_call"),
        "compaction_call" => Ok("compaction_call"),
        "tool_call" | "tool-calls" | "tool_calls" => Ok("tool_call"),
        "dispatch" | "dispatches" => Ok("dispatch"),
        "evaluation" | "evaluations" => Ok("evaluation"),
        "reply" | "replies" => Ok("reply"),
        _ => Err(StoreError::Invalid(format!(
            "unknown resource kind: {kind}"
        ))),
    }
}
fn now(c: &Connection) -> Result<i64> {
    Ok(c.query_row("SELECT unixepoch()", [], |r| r.get(0))?)
}
fn load(c: &Connection, owner: &str, kind: &str, key: &str) -> Result<Value> {
    let raw: String = c
        .query_row(
            "SELECT doc FROM objects WHERE kind=? AND owner=? AND id=?",
            params![kind, owner, key],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(StoreError::NotFound)?;
    Ok(serde_json::from_str(&raw)?)
}
fn create(
    c: &Connection,
    owner: &str,
    kind: &str,
    key: &str,
    parent: Option<&str>,
    mut doc: Value,
) -> Result<Value> {
    expect_object(&doc)?;
    doc["id"] = json!(key);
    doc[format!("{kind}_id")] = json!(key);
    doc["owner"] = json!(owner);
    doc["created_at"] = json!(now(c)?);
    let n = c.execute("INSERT INTO objects(kind,id,owner,parent,doc) VALUES(?,?,?,?,?) ON CONFLICT(kind,id) DO NOTHING",
        params![kind,key,owner,parent,doc.to_string()])?;
    if n == 0 {
        return Err(StoreError::Conflict(format!("{kind} ID already exists")));
    }
    Ok(doc)
}
fn save(c: &Connection, kind: &str, doc: &Value) -> Result<()> {
    if kind == "run" {
        observation::close(c, doc)?;
    }
    let n = c.execute(
        "UPDATE objects SET doc=? WHERE kind=? AND id=? AND owner=?",
        params![
            doc.to_string(),
            kind,
            field(doc, "id")?,
            field(doc, "owner")?
        ],
    )?;
    if n == 0 {
        return Err(StoreError::NotFound);
    }
    Ok(())
}
pub(crate) fn validate_session_options(body: &Value) -> Result<()> {
    expect_object(body)?;
    if [
        "selection",
        "_selection_version",
        "workspace",
        "workspaces",
        "services",
        "capability_access",
        "allowed_selection",
        "default_selection",
        "capability_mode",
        "grants",
        "tools",
        "toolsets",
    ]
    .iter()
    .any(|k| body.get(*k).is_some())
    {
        return Err(StoreError::Invalid(
            "configure tool access on the Agent".into(),
        ));
    }
    if body.get("chat_route").is_some() || body.get("work_session").is_some() {
        return Err(StoreError::Invalid(
            "Chat routes are assigned by the host".into(),
        ));
    }
    Ok(())
}
fn create_session_in(c: &Connection, owner: &str, body: Value) -> Result<Value> {
    validate_session_options(&body)?;
    // The Agent lookup can precede this transaction. Fence concurrent retirement.
    if let Some(agent) = body["agent_id"].as_str()
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_retired WHERE agent=?)",
            [agent],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Err(StoreError::NotFound);
    }
    let key = body["id"]
        .as_str()
        .or(body["session_id"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| id("ses"));
    create(c, owner, "session", &key, None, body)
}
fn fetch_many(c: &Connection, sql: &str, args: impl loom_core::db::Params) -> Result<Vec<Value>> {
    let stmt = c.prepare(sql)?;
    let raw = stmt.query_map(args, |r| r.get::<_, String>(0))?;
    let mut docs = vec![];
    for row in raw {
        docs.push(serde_json::from_str(&row?)?);
    }
    Ok(docs)
}
fn user_preview(content: &Value) -> Option<String> {
    let text_parts = content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str());
    let mut preview: String = content
        .as_str()
        .into_iter()
        .chain(text_parts)
        .flat_map(str::split_whitespace)
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(48)
        .collect();
    if preview.ends_with(' ') {
        preview.pop();
    }
    (!preview.is_empty()).then_some(preview)
}
fn add_session_previews(c: &Connection, owner: &str, sessions: &mut [Value]) -> Result<()> {
    let user_items = c.prepare(
        "SELECT doc -> '$.content' FROM history WHERE owner=?1 AND session=?2
         AND json_extract(doc,'$.role')='user'
         AND coalesce(json_extract(doc,'$.event.source'),json_extract(doc,'$.event.source_id'),'user')='user'
         AND json_type(doc,'$.content') IN ('text','array') ORDER BY seq",
    )?;
    for session in sessions {
        if session["chat_route"] == true
            || session["title"]
                .as_str()
                .is_some_and(|title| !title.trim().is_empty())
        {
            continue;
        }
        let mut items = user_items.query(params![owner, field(session, "id")?])?;
        while let Some(item) = items.next()? {
            let content = serde_json::from_str(&item.get::<_, String>(0)?)?;
            if let Some(preview) = user_preview(&content) {
                session["first_user_preview"] = json!(preview);
                break;
            }
        }
    }
    Ok(())
}
fn append_history(
    c: &Connection,
    owner: &str,
    session: &str,
    origin: &str,
    item: &Value,
) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO history(owner,session,origin,doc) VALUES(?,?,?,?)",
        params![owner, session, origin, item.to_string()],
    )?;
    Ok(())
}
fn create_event(c: &Connection, owner: &str, body: Value) -> Result<Value> {
    delivery::validate_turn_scope(&body)?;
    let eid = id("evt");
    let doc = create(c, owner, "event", &eid, None, body)?;
    c.execute("INSERT INTO outbox(event_id) VALUES(?)", [&eid])?;
    Ok(doc)
}
pub(crate) fn emit(c: &Connection, owner: &str, ty: &str, body: Value) -> Result<Value> {
    let mut event = body;
    event["type"] = json!(ty);
    event["source"] = json!("loom");
    create_event(c, owner, event)
}
fn remember(
    c: &Connection,
    owner: &str,
    op: &str,
    key: Option<&str>,
    request: &Value,
    resource: &str,
) -> Result<()> {
    if let Some(k) = key {
        c.execute(
            "INSERT INTO requests(owner,op,key,request,resource) VALUES(?,?,?,?,?)",
            params![owner, op, k, request.to_string(), resource],
        )?;
    }
    Ok(())
}
fn replay(
    c: &Connection,
    owner: &str,
    op: &str,
    key: Option<&str>,
    request: &Value,
) -> Result<Option<String>> {
    let Some(key) = key else { return Ok(None) };
    if key.is_empty() {
        return Err(StoreError::Invalid("empty idempotency key".into()));
    }
    let prior: Option<(String, String)> = c
        .query_row(
            "SELECT request,resource FROM requests WHERE owner=? AND op=? AND key=?",
            params![owner, op, key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match prior {
        Some((v, k)) if serde_json::from_str::<Value>(&v)? == *request => Ok(Some(k)),
        Some(_) => Err(StoreError::Conflict(
            "idempotency key already bound to different input".into(),
        )),
        None => Ok(None),
    }
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut c = crate::database::open(path)?;
        c.busy_timeout(Duration::from_secs(5))?;
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        let journal = loom_core::journal::Journal::attach(&mut c, "remote-agent")
            .map_err(|e| StoreError::Storage(e.to_string()))?;
        let migration = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        initialize_shared_schema(&migration)?;
        migration.execute_batch(include_str!("store/chat.sql"))?;
        migration.execute_batch("
            CREATE TABLE IF NOT EXISTS history(seq INTEGER PRIMARY KEY,owner TEXT NOT NULL,session TEXT NOT NULL,
              origin TEXT NOT NULL,doc TEXT NOT NULL,UNIQUE(owner,session,origin));
            CREATE INDEX IF NOT EXISTS history_session_order ON history(owner,session,seq);
            CREATE INDEX IF NOT EXISTS session_compactions ON objects(owner,json_extract(doc,'$.session_id'),seq)
              WHERE kind='compaction_call' AND json_extract(doc,'$.status')='completed';
            CREATE INDEX IF NOT EXISTS session_background_compactions ON objects(owner,json_extract(doc,'$.session_id'),seq)
              WHERE kind='compaction_call' AND doc->>'mode'='background';
            CREATE INDEX IF NOT EXISTS console_recent_objects ON objects(owner,kind,seq)
              WHERE kind='session' OR kind='run';
            CREATE INDEX IF NOT EXISTS console_run_status ON objects(owner,json_extract(doc,'$.status'))
              WHERE kind='run';
            CREATE INDEX IF NOT EXISTS usage_by_time ON objects(owner,(CAST(json_extract(doc,'$.created_at') AS BIGINT)),parent)
              WHERE kind IN ('model_call','compaction_call');
            CREATE INDEX IF NOT EXISTS usage_by_matter ON objects(owner,json_extract(doc,'$.agent_id'),
              (coalesce(json_extract(doc,'$.transferred_to'),json_extract(doc,'$.matter_id'),json_extract(doc,'$.agent_snapshot._matter.matter_id'))))
              WHERE kind='run';
            CREATE INDEX IF NOT EXISTS pending_access_requests ON objects(owner,seq)
              WHERE kind='tool_call' AND json_extract(doc,'$.tool_id')='remote_agent.access'
                AND json_extract(doc,'$.status') IN ('awaiting_approval','pending_approval');
            CREATE TABLE IF NOT EXISTS workq(seq INTEGER PRIMARY KEY,run_id TEXT NOT NULL UNIQUE,owner TEXT NOT NULL,
              ready INTEGER NOT NULL DEFAULT 1,token TEXT,worker TEXT,expires INTEGER);
            CREATE INDEX IF NOT EXISTS work_ready ON workq(ready,expires,seq);
            CREATE TABLE IF NOT EXISTS run_stream(seq INTEGER PRIMARY KEY,run_id TEXT NOT NULL,
              model_call_id TEXT NOT NULL,attempt_id TEXT NOT NULL,event TEXT NOT NULL,text TEXT);
            CREATE INDEX IF NOT EXISTS run_stream_cursor ON run_stream(run_id,seq);
            CREATE INDEX IF NOT EXISTS run_stream_call ON run_stream(model_call_id,seq);
            CREATE INDEX IF NOT EXISTS run_attempt_count ON run_stream(model_call_id) WHERE event='attempt_started';
            CREATE INDEX IF NOT EXISTS run_terminal_events ON objects(owner,json_extract(doc,'$.run_id'),json_extract(doc,'$.type'))
              WHERE kind='event' AND json_extract(doc,'$.source')='loom' AND json_extract(doc,'$.type') IN ('run.completed','run.failed','run.cancelled');
            CREATE TABLE IF NOT EXISTS consumed(consumer TEXT NOT NULL,event_id TEXT NOT NULL,
              PRIMARY KEY(consumer,event_id));
            CREATE TABLE IF NOT EXISTS local_bus_groups(consumer TEXT PRIMARY KEY, last_claimed INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS local_bus_pending(consumer TEXT NOT NULL, seq INTEGER NOT NULL,
               lease TEXT NOT NULL, expires_ms INTEGER NOT NULL, PRIMARY KEY(consumer,seq));
            CREATE INDEX IF NOT EXISTS local_bus_expiry ON local_bus_pending(consumer,expires_ms,seq);
            CREATE TABLE IF NOT EXISTS subscription_results(consumer TEXT NOT NULL,event_id TEXT NOT NULL,
               result TEXT NOT NULL,PRIMARY KEY(consumer,event_id));
            CREATE TABLE IF NOT EXISTS replyq(seq INTEGER PRIMARY KEY,reply_id TEXT NOT NULL UNIQUE,
               owner TEXT NOT NULL,ready INTEGER NOT NULL DEFAULT 1,token TEXT,worker TEXT,expires INTEGER);
            CREATE TABLE IF NOT EXISTS run_steps(run_id TEXT NOT NULL,step INTEGER NOT NULL,
               ready_receipt_ms INTEGER,started_ms INTEGER,committed_ms INTEGER,worker TEXT,
               PRIMARY KEY(run_id,step));
            CREATE TABLE IF NOT EXISTS management_waits(
              owner TEXT NOT NULL, call_id TEXT PRIMARY KEY, parent_run TEXT NOT NULL,
              child_run TEXT NOT NULL, due INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS requests(owner TEXT NOT NULL,op TEXT NOT NULL,key TEXT NOT NULL,
              request TEXT NOT NULL,resource TEXT NOT NULL,PRIMARY KEY(owner,op,key));
            CREATE TABLE IF NOT EXISTS wakeups(
              owner TEXT NOT NULL,agent TEXT NOT NULL,name TEXT NOT NULL,
              id TEXT NOT NULL UNIQUE,revision INTEGER NOT NULL,due INTEGER,doc TEXT NOT NULL,
              PRIMARY KEY(owner,agent,name));
            CREATE INDEX IF NOT EXISTS wakeups_due ON wakeups(due,id) WHERE due IS NOT NULL;
            CREATE TABLE IF NOT EXISTS operation_watches(
              owner TEXT NOT NULL,connection TEXT NOT NULL,instance TEXT NOT NULL,operation TEXT NOT NULL,
              id TEXT NOT NULL UNIQUE,due INTEGER,lease TEXT,doc TEXT NOT NULL,
              PRIMARY KEY(owner,connection,instance,operation));
            CREATE INDEX IF NOT EXISTS operation_watches_due ON operation_watches(due,id) WHERE due IS NOT NULL;
            CREATE INDEX IF NOT EXISTS operation_watches_session ON operation_watches(owner,json_extract(doc,'$.session_id')) WHERE due IS NOT NULL;
            CREATE INDEX IF NOT EXISTS operation_watches_parent ON operation_watches(owner,json_extract(doc,'$.parent_id'));
            CREATE TABLE IF NOT EXISTS matter_watches(
              owner TEXT NOT NULL,agent TEXT NOT NULL,mid TEXT NOT NULL,id TEXT PRIMARY KEY,
              due BIGINT,lease TEXT,doc TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS matter_watches_scope ON matter_watches(owner,agent,mid);
            CREATE INDEX IF NOT EXISTS matter_watches_pending ON matter_watches(due) WHERE due IS NOT NULL;
            CREATE TABLE IF NOT EXISTS matter_event_receipts(
              watch TEXT NOT NULL,source_event TEXT NOT NULL,decision TEXT NOT NULL,received BIGINT NOT NULL,
              PRIMARY KEY(watch,source_event));
            CREATE TABLE IF NOT EXISTS matters(
              owner TEXT NOT NULL,agent TEXT NOT NULL,mid TEXT NOT NULL,sid TEXT NOT NULL,
              position_id INTEGER NOT NULL DEFAULT 0,doc TEXT NOT NULL,
              PRIMARY KEY(owner,agent,mid),UNIQUE(owner,sid));
            CREATE TABLE IF NOT EXISTS matter_handoffs(
              owner TEXT NOT NULL,agent TEXT NOT NULL,mid TEXT NOT NULL,revision BIGINT NOT NULL,
              previous_sid TEXT NOT NULL,next_sid TEXT NOT NULL,
              PRIMARY KEY(owner,previous_sid),UNIQUE(owner,agent,mid,revision));
            CREATE TABLE IF NOT EXISTS matter_inbox(
              owner TEXT NOT NULL,agent TEXT NOT NULL,mid TEXT NOT NULL,eid TEXT NOT NULL,
              ordinal INTEGER NOT NULL,stamp INTEGER NOT NULL,marked INTEGER NOT NULL DEFAULT 0,
              shown INTEGER NOT NULL DEFAULT 0,consumed INTEGER NOT NULL DEFAULT 0,claim TEXT,
              doc TEXT NOT NULL,PRIMARY KEY(owner,agent,mid,eid),UNIQUE(owner,agent,mid,ordinal));
            CREATE INDEX IF NOT EXISTS matter_pending ON matter_inbox(owner,agent,mid,ordinal)
              WHERE consumed=0;
            CREATE TABLE IF NOT EXISTS context_forks(
              child_sid TEXT PRIMARY KEY, owner TEXT NOT NULL, agent TEXT NOT NULL,
              parent_sid TEXT NOT NULL, parent_run TEXT NOT NULL, mid TEXT, gid TEXT NOT NULL,
              op TEXT NOT NULL, ordinal BIGINT NOT NULL, rid TEXT NOT NULL UNIQUE,
              expires BIGINT NOT NULL, route TEXT NOT NULL, join_id TEXT, promotion TEXT,
              UNIQUE(owner,agent,op,ordinal));
            CREATE INDEX IF NOT EXISTS context_group ON context_forks(owner,agent,gid,ordinal);
            CREATE INDEX IF NOT EXISTS context_parent ON context_forks(parent_run);
            CREATE INDEX IF NOT EXISTS context_due ON context_forks(route,expires);
            CREATE TABLE IF NOT EXISTS context_waits(
              join_id TEXT PRIMARY KEY,owner TEXT NOT NULL,agent TEXT NOT NULL,
              parent_run TEXT NOT NULL UNIQUE,deadline BIGINT NOT NULL,state TEXT NOT NULL,
              doc TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS context_pending ON context_waits(state,deadline);
            CREATE TABLE IF NOT EXISTS instance_settings(name TEXT PRIMARY KEY,value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS webui_logins(
              id TEXT PRIMARY KEY, binding BLOB NOT NULL, expires INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS suggestion_usage(owner TEXT NOT NULL,subject TEXT NOT NULL,
              minute INTEGER NOT NULL,samples INTEGER NOT NULL,PRIMARY KEY(owner,subject));
            CREATE TABLE IF NOT EXISTS model_routes(
              id TEXT PRIMARY KEY,
              doc TEXT NOT NULL,
              secret BLOB
            );
        ")?;
        native::migrate_dispatch_routes(&migration)?;
        matter::workflow::migrate_direct_messages(&migration)?;
        permits::migrate_native_questions(&migration)?;
        // A Session never grants or narrows tools. Leave historical Run
        // snapshots and pending reviews intact, without promoting any old choices.
        if migration.execute(
            "INSERT INTO instance_settings(name,value) VALUES('agent_tool_scope_v1','1') ON CONFLICT(name) DO NOTHING",
            [],
        )? != 0 {
            for mut session in fetch_many(
                &migration,
                "SELECT doc FROM objects WHERE kind='session'",
                [],
            )? {
                let mut changed = false;
                if let Some(fields) = session.as_object_mut() {
                    for field in ["selection","_selection_version","workspace","workspaces","services"] {
                        changed |= fields.remove(field).is_some();
                    }
                }
                if changed {
                    save(&migration, "session", &session)?;
                }
            }
        }
        migration.commit()?;
        Ok(Self {
            journal,
            db: Arc::new(Mutex::new(c)),
            instance: Arc::default(),
            matter_cursor: Arc::default(),
            catalog: None,
        })
    }
    pub fn with_catalog(mut self, catalog: crate::catalog::Catalog) -> Result<Self> {
        self.catalog = Some(catalog);
        Ok(self)
    }
    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let c = self
            .db
            .lock()
            .map_err(|_| StoreError::Storage("database mutex poisoned".into()))?;
        f(&c)
    }
    pub fn instance_id(&self) -> Result<String> {
        if let Some(id) = self.instance.get() {
            return Ok(id.clone());
        }
        let id: String = self.tx(|c| {
            c.execute(
                "INSERT OR IGNORE INTO instance_settings(name,value) VALUES('instance_id',?)",
                [Uuid::new_v4().to_string()],
            )?;
            Ok(c.query_row(
                "SELECT value FROM instance_settings WHERE name='instance_id'",
                [],
                |r| r.get(0),
            )?)
        })?;
        Ok(self.instance.get_or_init(|| id).clone())
    }
    fn tx<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut c = self
            .db
            .lock()
            .map_err(|_| StoreError::Storage("database mutex poisoned".into()))?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let val = f(&tx)?;
        tx.commit()?;
        Ok(val)
    }
    pub fn get(&self, owner: &str, kind: &str, key: &str) -> Result<Value> {
        self.read(|c| load(c, owner, kind_name(kind)?, key))
    }
    pub fn list(&self, owner: &str, kind: &str, parent: Option<&str>) -> Result<Value> {
        let k = kind_name(kind)?;
        self.read(|c| {
            Ok(Value::Array(match parent {
                Some(p) => fetch_many(
                    c,
                    "SELECT doc FROM objects WHERE owner=? AND kind=? AND parent=? ORDER BY seq",
                    params![owner, k, p],
                )?,
                None => fetch_many(
                    c,
                    "SELECT doc FROM objects WHERE owner=? AND kind=? ORDER BY seq",
                    params![owner, k],
                )?,
            }))
        })
    }
    /// Workspace history is observational. Only a Run snapshot links a
    /// conversation to a workspace; it never contributes to authorization.
    pub(crate) fn workspace_sessions(&self, owner: &str) -> Result<Value> {
        self.read(|c| {
            let mut sessions = std::collections::BTreeMap::new();
            let stmt = c.prepare(
                "SELECT DISTINCT s.id,json_extract(s.doc,'$.agent_id'),json_extract(s.doc,'$.title'),
                     json_extract(r.doc,'$.workspaces')
                 FROM objects s JOIN objects r ON r.owner=s.owner AND r.parent=s.id
                 WHERE s.owner=? AND s.kind='session' AND r.kind='run'
                   AND json_type(r.doc,'$.workspaces')='array'",
            )?;
            let mut rows = stmt.query([owner])?;
            while let Some(row) = rows.next()? {
                let sid: String = row.get(0)?;
                let agent: Option<String> = row.get(1)?;
                let title: Option<String> = row.get(2)?;
                let workspaces: Vec<Value> = serde_json::from_str(&row.get::<_, String>(3)?)?;
                for workspace in workspaces {
                    let session = sessions.entry(sid.clone()).or_insert_with(||
                        json!({"id":sid, "agent_id":agent, "title":title, "workspaces":[]}));
                    let projects = session["workspaces"].as_array_mut().unwrap();
                    if !projects.iter().any(|p| p["instance"]==workspace["instance"] && p["workspace_ref"]==workspace["workspace_ref"]) {
                        projects.push(workspace);
                    }
                }
            }
            Ok(Value::Array(sessions.into_values().collect()))
        })
    }

    pub fn sessions_with_previews(&self, owner: &str, agent_id: Option<&str>) -> Result<Value> {
        self.read(|c| {
            let mut sessions = fetch_many(
                c,
                "SELECT doc FROM objects WHERE owner=?1 AND kind='session'
                 AND (?2 IS NULL OR json_extract(doc,'$.agent_id')=?2) ORDER BY seq",
                params![owner, agent_id],
            )?;
            add_session_previews(c, owner, &mut sessions)?;
            Ok(Value::Array(sessions))
        })
    }
    pub fn session_compactions(
        &self,
        owner: &str,
        sid: &str,
        model: &str,
        provider_model: &str,
        run_id: &str,
        call_key: &str,
    ) -> Result<Vec<Value>> {
        self.read(|c| fetch_many(c,
            "SELECT doc FROM (
               SELECT seq,doc FROM objects WHERE kind='compaction_call' AND json_extract(doc,'$.status')='completed'
                 AND owner=?1 AND json_extract(doc,'$.session_id')=?2 AND doc->>'model'=?3 AND doc->>'provider_model'=?4
               UNION ALL
               SELECT seq,doc FROM objects WHERE kind='compaction_call' AND owner=?1 AND parent=?5
                 AND doc->>'call_key'=?6 AND doc->>'status'<>'completed'
             ) ORDER BY seq",
            params![owner,sid,model,provider_model,run_id,call_key]))
    }
    pub fn history(&self, owner: &str, sid: &str) -> Result<Value> {
        self.read(|c| {
            load(c, owner, "session", sid)?;
            Ok(Value::Array(fetch_many(
                c,
                "SELECT doc FROM history WHERE owner=? AND session=? ORDER BY seq",
                params![owner, sid],
            )?))
        })
    }
    pub fn create_session(&self, owner: &str, body: Value) -> Result<Value> {
        self.tx(|c| create_session_in(c, owner, body))
    }
    pub fn rename_session(
        &self,
        owner: &str,
        sid: &str,
        title: &str,
        expected_revision: Option<&str>,
    ) -> Result<Value> {
        self.tx(|c| Self::rename_session_in(c, owner, sid, title, expected_revision))
    }
    pub fn post_event(&self, owner: &str, body: Value, key: Option<&str>) -> Result<Value> {
        self.tx(|c| {
            let source = body["source"]
                .as_str()
                .or(body["source_id"].as_str())
                .unwrap_or("user");
            let op = format!("event:{source}");
            let key = key.or(body["source_event_id"].as_str());
            if let Some(k) = replay(c, owner, &op, key, &body)? {
                return load(c, owner, "event", &k);
            }
            let doc = create_event(c, owner, body.clone())?;
            remember(c, owner, &op, key, &body, field(&doc, "id")?)?;
            Ok(doc)
        })
    }
    pub fn pending_events(&self, limit: usize) -> Result<Vec<Value>> {
        self.read(|c| {
            fetch_many(
                c,
                "SELECT o.doc FROM outbox b JOIN objects o ON o.id=b.event_id AND o.kind='event'
            WHERE b.published=0 ORDER BY b.seq LIMIT ?",
                [limit.min(i64::MAX as usize) as i64],
            )
        })
    }
    pub fn published(&self, event_id: &str) -> Result<()> {
        self.tx(|c| {
            let n = c.execute("UPDATE outbox SET published=1 WHERE event_id=?", [event_id])?;
            if n == 0 {
                return Err(StoreError::NotFound);
            }
            Ok(())
        })
    }
    pub fn consume_event(&self, consumer: &str, event_id: &str) -> Result<bool> {
        self.consume_event_result(consumer, event_id, &Value::Null)
    }
    pub fn consume_event_result(
        &self,
        consumer: &str,
        event_id: &str,
        result: &Value,
    ) -> Result<bool> {
        self.tx(|c| {
            if !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM outbox WHERE event_id=?)",
                [event_id],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(StoreError::NotFound);
            }
            let inserted = c.execute(
                "INSERT OR IGNORE INTO consumed(consumer,event_id) VALUES(?,?)",
                params![consumer, event_id],
            )? == 1;
            if inserted {
                if consumer == "runtime" {
                    work::apply_runtime_event(c, event_id)?;
                }
                c.execute(
                    "INSERT INTO subscription_results(consumer,event_id,result) VALUES(?,?,?)",
                    params![consumer, event_id, result.to_string()],
                )?;
            }
            Ok(inserted)
        })
    }
    pub fn subscription_result(&self, consumer: &str, event_id: &str) -> Result<Option<Value>> {
        self.read(|c| {
            let result: Option<String> = c
                .query_row(
                    "SELECT result FROM subscription_results WHERE consumer=? AND event_id=?",
                    params![consumer, event_id],
                    |r| r.get(0),
                )
                .optional()?;
            result
                .map(|raw| serde_json::from_str(&raw).map_err(StoreError::from))
                .transpose()
        })
    }
}
