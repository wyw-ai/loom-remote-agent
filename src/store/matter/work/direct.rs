//! One row per actual utterance, independent of model runs and Session changes.
//! The stable ID of an incoming message is its host-created Event ID.
use super::*;

const PAGE: i64 = 100;
const MESSAGE: &str = "direct_message";

pub(super) fn is_private(m: &Value, agent: &str) -> bool {
    m["agent_id"] == agent && m["work_scope"] == scope("private", &json!(agent))
}

pub(super) fn message(c: &Connection, owner: &str, agent: &str, key: &str) -> Result<Value> {
    let row = load(c, owner, MESSAGE, key)?;
    if row["agent_id"] != agent {
        return Err(StoreError::NotFound);
    }
    Ok(row)
}

pub(super) fn put(c: &Connection, owner: &str, agent: &str, message: &Value) -> Result<()> {
    c.execute(
        "INSERT INTO objects(kind,id,owner,parent,doc) VALUES('direct_message',?,?,?,?)",
        params![
            field(message, "message_id")?,
            owner,
            agent,
            message.to_string()
        ],
    )?;
    Ok(())
}

fn excerpt(value: &Value, max: usize) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(max)
        .collect()
}

pub(super) fn cite(msg: &mut Value, original: &Value) {
    msg["reply_to"] = original["message_id"].clone();
    if original["event_id"].is_string() {
        msg["reply_to_event_id"] = original["event_id"].clone();
    }
    msg["quote"] = json!({"message_id":original["message_id"],"role":original["role"],
        "content":excerpt(&original["content"],256)});
}

pub(super) fn incoming(
    c: &Connection,
    owner: &str,
    agent: &str,
    event: &Value,
    delivery: &Value,
    body: &Value,
) -> Result<()> {
    let m = lookup(c, owner, agent, field(delivery, "matter_id")?)?;
    if !is_private(&m, agent) {
        return Err(StoreError::NotFound);
    }
    let mut item = json!({"message_id":event["id"], "agent_id":agent,"source":"ra","role":"user",
        "content":event["content"],"created_at":event["created_at"],"event_id":event["id"],
        "delivery_id":delivery["id"],"session_id":delivery["session_id"]});
    if m["reception"] != true {
        item["matter_id"] = m["matter_id"].clone();
    }
    if let Some(key) = body
        .get("reply_to")
        .or_else(|| body.get("reply_to_event_id"))
        .and_then(Value::as_str)
    {
        cite(&mut item, &message(c, owner, agent, key)?);
    }
    put(c, owner, agent, &item)
}

// Associate only this actual input (plus earlier sends on that very Run)
// when claiming a reusable reception. Previous subjects stay untouched.
pub(super) fn associate(
    c: &Connection,
    owner: &str,
    m: &Value,
    eid: &str,
    forwarded: Option<&Value>,
) -> Result<()> {
    let agent = field(m, "agent_id")?;
    if !is_private(m, agent) {
        return Ok(());
    }
    let mut item = match message(c, owner, agent, eid) {
        // Timers and app events have no native user message.
        Err(StoreError::NotFound) => return Ok(()),
        value => value?,
    };
    let delivery = load(c, owner, "delivery", field(&item, "delivery_id")?)?;
    if let Some(target) = forwarded {
        if target["event_id"] != eid
            || target["matter_id"] != m["matter_id"]
            || target["transferred_from_run_id"] != delivery["run_id"]
        {
            return Err(StoreError::NotFound);
        }
        item["delivery_id"] = target["id"].clone();
        item["session_id"] = target["session_id"].clone();
    }
    item["matter_id"] = m["matter_id"].clone();
    c.execute(
        "UPDATE objects SET doc=? WHERE kind='direct_message' AND owner=? AND parent=? AND id=?",
        params![item.to_string(), owner, agent, eid],
    )?;
    if let Some(rid) = delivery["run_id"].as_str() {
        let sent = fetch_many(
            c,
            "SELECT doc FROM objects WHERE owner=? AND parent=? AND kind='direct_message'
             AND seq>(SELECT seq FROM objects WHERE kind='direct_message' AND id=?)
             AND json_extract(doc,'$.run_id')=? AND json_extract(doc,'$.matter_id') IS NULL",
            [owner, agent, eid, rid],
        )?;
        for mut row in sent {
            row["matter_id"] = m["matter_id"].clone();
            c.execute(
                "UPDATE objects SET doc=? WHERE owner=? AND parent=? AND kind='direct_message' AND id=?",
                params![row.to_string(), owner, agent, field(&row, "message_id")?],
            )?;
        }
    }
    Ok(())
}

pub(super) fn assistant(
    agent: &str,
    run: &Value,
    private: bool,
    content: &str,
    stamp: i64,
) -> Value {
    let mut item = json!({"message_id":id("msg"),"role":"assistant","agent_id":agent,
        "content":content,"source":"ra","created_at":stamp,"status":"sent"});
    if private {
        item["session_id"] = run["session_id"].clone();
        item["run_id"] = run["id"].clone();
        if matches!(run["input"]["source"].as_str(), Some("oi.event" | "loom"))
            && run["input"]["type"] != "matter.transfer"
        {
            item["automatic"] = true.into();
        }
    }
    item
}

fn receipt(item: &Value) -> Value {
    json!({"status":"sent","to":"owner","message_id":item["message_id"],
        "created_at":item["created_at"],"reply_to":item["reply_to"]})
}

impl Store {
    pub(crate) fn send_direct_message(&self, w: &Work, args: &Value, key: &str) -> Result<Value> {
        keys(args, &["to", "content", "reply_to", "end_turn"])?;
        if args["to"] != "owner" {
            return Err(invalid(
                "to must be owner for the Agent's own RA direct chat",
            ));
        }
        if args.get("end_turn").is_some_and(|v| !v.is_boolean()) {
            return Err(invalid("end_turn must be boolean"));
        }
        let content = text(args, "content", 131072)?;
        self.tx(|c| {
            let run = work::run_for_lease(c, w)?;
            let owner = field(&run, "owner")?;
            let agent = field(&run, "agent_id")?;
            let op = format!("direct.send:{}", field(&run, "id")?);
            if let Some(prior) = replay(c, owner, &op, Some(key), args)? {
                return Ok(receipt(&message(c, owner, agent, &prior)?));
            }
            let session = field(&run, "session_id")?;
            let here = current(c, owner, session)?.filter(|m| is_private(m, agent));
            let mut item = assistant(agent, &run, here.is_some(), content, now(c)?);
            if let Some(m) = here.filter(|m| m["reception"] != true) {
                item["matter_id"] = m["matter_id"].clone();
            }
            if args.get("reply_to").is_some() {
                let original = message(c, owner, agent, text(args, "reply_to", 200)?)?;
                cite(&mut item, &original);
            }
            put(c, owner, agent, &item)?;
            remember(c, owner, &op, Some(key), args, field(&item, "message_id")?)?;
            Ok(receipt(&item))
        })
    }

    pub(crate) fn direct_context(&self, run: &Value) -> Result<Option<Value>> {
        let owner = field(run, "owner")?;
        let agent = field(run, "agent_id")?;
        let sid = field(run, "session_id")?;
        self.read(|c| {
            let Some(here) = current(c, owner, sid)?.filter(|m| is_private(m, agent)) else {
                return Ok(None);
            };
            let mut recent = fetch_many(
                c,
                "SELECT doc FROM objects WHERE owner=? AND kind='direct_message' AND parent=? ORDER BY seq DESC LIMIT 6",
                [owner, agent],
            )?;
            recent.reverse();
            let this = run["input"]["id"].as_str().unwrap_or_default();
            let active = if let Some(row) = recent.iter().find(|v| v["message_id"] == this) {
                Some(row.clone())
            } else if run["input"]["source"] == "user" || run["input"]["type"] == "matter.transfer" {
                match message(c, owner, agent, this) {
                    Err(StoreError::NotFound) => None,
                    value => Some(value?),
                }
            } else {
                None
            };
            let mut context = json!({"source":"ra","participant":"owner","current_message_id":null});
            if let Some(row) = active {
                context["current_message_id"] = row["message_id"].clone();
                if row["quote"].is_object() {
                    context["quote"] = row["quote"].clone();
                }
            }
            if here["reception"] != true {
                context["matter_id"] = here["matter_id"].clone();
            }
            context["recent"] = Value::Array(recent.into_iter().map(|v| {
                json!({
                    "message_id":v["message_id"],"role":v["role"],"content":excerpt(&v["content"],180),
                    "matter_id":v["matter_id"],"reply_to":v["reply_to"]
                })
            }).collect());
            Ok(Some(context))
        })
    }

    pub(crate) fn read_direct_messages(
        &self,
        owner: &str,
        agent: &str,
        message_id: &str,
    ) -> Result<Value> {
        self.tx(|c| {
            let seq = position(c, owner, agent, message_id)?;
            mark_read(c, owner, agent, seq)?;
            Ok(json!({"unread":unread(c,owner,agent)?}))
        })
    }

    pub(crate) fn direct_inbox(&self, owner: &str) -> Result<Value> {
        self.read(|c| {
            let stmt = c.prepare("WITH latest AS (
                SELECT parent,MAX(seq) AS last_seq FROM objects WHERE owner=? AND kind='direct_message' GROUP BY parent)
                SELECT d.doc, (SELECT COUNT(*) FROM objects n WHERE n.kind='direct_message' AND n.owner=d.owner AND n.parent=d.parent
                    AND n.seq>COALESCE(CAST(json_extract(r.doc,'$.position') AS BIGINT),0) AND json_extract(n.doc,'$.role')='assistant')
                FROM latest l JOIN objects d ON d.seq=l.last_seq
                JOIN catalog_current a ON a.kind='agent' AND a.id=d.parent
                JOIN catalog_versions v ON v.kind=a.kind AND v.id=a.id AND v.rev=a.rev AND json_extract(v.document,'$.owner')=d.owner
                LEFT JOIN objects r ON r.owner=d.owner AND r.parent=d.parent AND r.kind='direct_read'
                ORDER BY d.seq DESC")?;
            let mut items = vec![];
            for row in stmt.query_map([owner], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })? {
                let (raw, count) = row?;
                let mut item = preview(&serde_json::from_str(&raw)?);
                item["unread"] = count.into();
                items.push(item);
            }
            Ok(json!({"items":items}))
        })
    }
}

fn position(c: &Connection, owner: &str, agent: &str, message_id: &str) -> Result<i64> {
    c.query_row(
        "SELECT seq FROM objects WHERE owner=? AND kind='direct_message' AND parent=? AND id=?",
        [owner, agent, message_id],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(StoreError::NotFound)
}
pub(super) fn mark_read(c: &Connection, owner: &str, agent: &str, seq: i64) -> Result<()> {
    let key = scope("direct_read", &json!([owner, agent]));
    c.execute(
        "INSERT INTO objects(kind,id,owner,parent,doc) VALUES('direct_read',?,?,?,?)
            ON CONFLICT(kind,id) DO UPDATE SET doc=excluded.doc
            WHERE CAST(json_extract(objects.doc,'$.position') AS BIGINT) < ?",
        params![key, owner, agent, json!({"position":seq}).to_string(), seq],
    )?;
    Ok(())
}
fn unread(c: &Connection, owner: &str, agent: &str) -> Result<i64> {
    Ok(c.query_row("SELECT COUNT(*) FROM objects WHERE owner=? AND kind='direct_message' AND parent=?
        AND seq>COALESCE((SELECT CAST(json_extract(doc,'$.position') AS BIGINT) FROM objects
            WHERE owner=? AND kind='direct_read' AND parent=?),0) AND json_extract(doc,'$.role')='assistant'",
        [owner,agent,owner,agent],|r|r.get(0))?)
}
fn preview(item: &Value) -> Value {
    json!({"agent_id":item["agent_id"],"role":item["role"],"message_id":item["message_id"],
        "created_at":item["created_at"],"content":excerpt(&item["content"],160)})
}

pub(super) fn page(
    c: &Connection,
    owner: &str,
    agent: &str,
    mid: Option<&str>,
    brief: bool,
    before: Option<&str>,
) -> Result<Value> {
    let last:Option<String>=c.query_row("SELECT doc FROM objects WHERE owner=? AND kind='direct_message' AND parent=? ORDER BY seq DESC LIMIT 1",
        [owner,agent],|r|r.get(0)).optional()?;
    let last = last
        .map(|v| serde_json::from_str::<Value>(&v))
        .transpose()?;
    let mut result = json!({"last_message":last.as_ref().map(preview),"unread":unread(c,owner,agent)?,
        "items":[],"has_more":false});
    if brief || last.is_none() && before.is_none() {
        return Ok(result);
    }
    let until = before
        .map(|id| position(c, owner, agent, id))
        .transpose()?
        .unwrap_or(i64::MAX);
    let q=c.prepare("SELECT i.doc,json_extract(d.doc,'$.run_id'),json_extract(d.doc,'$.session_id'),json_extract(r.doc,'$.status')
        FROM objects i LEFT JOIN objects d ON d.owner=i.owner AND d.kind='delivery' AND d.id=json_extract(i.doc,'$.delivery_id')
        LEFT JOIN objects r ON r.owner=i.owner AND r.kind='run' AND r.id=json_extract(d.doc,'$.run_id')
        WHERE i.owner=? AND i.kind='direct_message' AND i.parent=? AND i.seq<?
        AND (?= '' OR json_extract(i.doc,'$.matter_id')=?) ORDER BY i.seq DESC LIMIT ?")?;
    let target = mid.unwrap_or("");
    let mut items = vec![];
    for row in q.query_map(
        params![owner, agent, until, target, target, PAGE + 1],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        },
    )? {
        let (raw, rid, sid, status) = row?;
        let mut item: Value = serde_json::from_str(&raw)?;
        if item["role"] == "user" {
            if let Some(sid) = sid {
                item["session_id"] = sid.into()
            }
            if let Some(rid) = rid {
                item["run_id"] = rid.into()
            }
            item["status"] = status.unwrap_or_else(|| "queued".to_owned()).into();
            item.as_object_mut().unwrap().remove("delivery_id");
        }
        items.push(item);
    }
    result["has_more"] = (items.len() > PAGE as usize).into();
    items.truncate(PAGE as usize);
    items.reverse();
    result["items"] = Value::Array(items);
    Ok(result)
}
