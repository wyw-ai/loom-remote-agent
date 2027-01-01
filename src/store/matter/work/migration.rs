//! Import the old public projection exactly once in the startup transaction.
//! No synthetic Event, inbox delivery, model history or new notification.
use super::*;
use std::collections::BTreeMap;

pub(in crate::store) fn migrate_direct_messages(c: &Connection) -> Result<()> {
    if c.execute(
        "INSERT INTO instance_settings(name,value) VALUES('native_direct_messages_v1','1') ON CONFLICT(name) DO NOTHING",
        [],
    )? == 0 {
        return Ok(());
    }
    let mut scopes = BTreeMap::new();
    let q = c.prepare(
        "SELECT owner,agent,doc FROM matters WHERE json_extract(doc,'$.work_source')='ra'",
    )?;
    for row in q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (owner, agent, raw) = row?;
        let m: Value = serde_json::from_str(&raw)?;
        if direct::is_private(&m, &agent) {
            scopes
                .entry((owner, agent))
                .or_insert_with(HashMap::new)
                .insert(field(&m, "matter_id")?.to_owned(), m);
        }
    }
    for ((owner, agent), matters) in scopes {
        migrate_scope(c, &owner, &agent, &matters)?;
    }
    Ok(())
}

fn migrate_scope(
    c: &Connection,
    owner: &str,
    agent: &str,
    matters: &HashMap<String, Value>,
) -> Result<()> {
    let mut sessions = matters
        .iter()
        .map(|(mid, m)| {
            (
                m["session_id"].as_str().unwrap_or_default().to_owned(),
                mid.clone(),
            )
        })
        .collect::<HashMap<_, _>>();
    let previous =
        c.prepare("SELECT previous_sid,mid FROM matter_handoffs WHERE owner=? AND agent=?")?;
    for row in previous.query_map([owner, agent], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (sid, mid) = row?;
        if matters.contains_key(&mid) {
            sessions.insert(sid, mid);
        }
    }
    let session_ids = json!(sessions.keys().collect::<Vec<_>>()).to_string();
    let mut cursor = 0i64;
    // Project only fields that the old private feed exposed. Do not fetch the
    // Run snapshot, thought transcript, hidden sessions or tool payloads.
    let q=c.prepare("SELECT seq,parent,id,CAST(json_extract(doc,'$.created_at') AS BIGINT),
             json_extract(doc,'$.input.source'),json_extract(doc,'$.input.type'),json_extract(doc,'$.input.id'),
             json_extract(doc,'$.delivery_id'),json_extract(doc,'$.transferred_to'),
             CAST(json_extract(doc,'$.matter_revision') AS BIGINT),
             CASE WHEN json_extract(doc,'$.status')='completed' THEN
                 CASE WHEN json_type(doc,'$.output')='text' THEN json_extract(doc,'$.output')
                 WHEN json_extract(doc,'$.output') IS NULL AND json_type(doc,'$.result')='text' THEN json_extract(doc,'$.result') END
             END
             FROM objects WHERE kind='run' AND owner=? AND seq>? AND json_extract(doc,'$.agent_id')=?
             AND parent IN (SELECT value FROM json_each(?))
             AND (coalesce(json_extract(doc,'$.input.type'),'')<>'matter.transfer' OR json_extract(doc,'$.transferred_from_run_id') IS NOT NULL)
             ORDER BY seq LIMIT 128")?;
    loop {
        let start = cursor;
        for row in q.query_map(params![owner, start, agent, session_ids], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<String>>(10)?,
            ))
        })? {
            let (seq, sid, rid, at, source, kind, eid, did, forward, revision, output) = row?;
            cursor = seq;
            let mid = forward.as_ref().unwrap_or(&sessions[&sid]);
            let Some(m) = matters.get(mid) else { continue };
            let claimed = m["reception"] != true
                && (forward.is_some()
                    || m["claimed_event"].as_str() == eid.as_deref()
                    || !(m["claimed_event"].is_string() && revision == Some(1)));
            if source.as_deref() == Some("user")
                && let (Some(eid), Some(did)) = (eid, did)
            {
                import_user(c, owner, agent, &eid, &did, claimed.then_some(mid.as_str()))?;
            }
            if forward.is_none()
                && let Some(text) = output.filter(|s| !s.is_empty())
            {
                let run = json!({"session_id":sid,"id":rid,"input":{"source":source,"type":kind}});
                let mut item = direct::assistant(agent, &run, true, &text, at);
                item["message_id"] = scope("legacy-assistant", &json!([owner, agent, rid])).into();
                if claimed {
                    item["matter_id"] = json!(mid)
                }
                direct::put(c, owner, agent, &item)?;
            }
        }
        if start == cursor {
            break;
        }
    }
    let q=c.prepare("SELECT i.eid,json_extract(i.doc,'$.delivery_id'),i.mid FROM matter_inbox i
        JOIN objects e ON e.owner=i.owner AND e.kind='event' AND e.id=i.eid
        WHERE i.owner=? AND i.agent=? AND i.consumed=0 AND json_extract(i.doc,'$.instruction') IS NULL
        AND json_extract(e.doc,'$.source')='user' ORDER BY e.seq")?;
    for row in q.query_map([owner, agent], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (eid, did, mid) = row?;
        if let Some(m) = matters.get(&mid) {
            import_user(
                c,
                owner,
                agent,
                &eid,
                &did,
                (m["reception"] != true).then_some(mid.as_str()),
            )?;
        }
    }
    let last:i64=c.query_row("SELECT COALESCE(MAX(seq),0) FROM objects WHERE kind='direct_message' AND owner=? AND parent=?",
        [owner,agent],|r|r.get(0))?;
    if last > 0 {
        direct::mark_read(c, owner, agent, last)?;
    }
    Ok(())
}

fn import_user(
    c: &Connection,
    owner: &str,
    agent: &str,
    eid: &str,
    did: &str,
    mid: Option<&str>,
) -> Result<()> {
    let e = load(c, owner, "event", eid)?;
    let d = reply_delivery(c, owner, load(c, owner, "delivery", did)?)?;
    if e["source"] != "user" || !e["content"].is_string() || d["event_id"] != eid {
        return Ok(());
    }
    let mut item = json!({"message_id":eid,"event_id":eid,"agent_id":agent,"source":"ra","role":"user",
        "created_at":e["created_at"],"content":e["content"],"session_id":d["session_id"],"delivery_id":d["id"]});
    if let Some(mid) = mid {
        item["matter_id"] = json!(mid)
    }
    let raw: Option<String> = c
        .query_row(
            "SELECT request FROM requests WHERE owner=? AND op=? AND resource=? LIMIT 1",
            params![owner, format!("work.new:{agent}"), eid],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = raw
        && let Some(prev) = serde_json::from_str::<Value>(&raw)?["reply_to_event_id"].as_str()
        && let Ok(original) = direct::message(c, owner, agent, prev)
    {
        direct::cite(&mut item, &original);
    }
    direct::put(c, owner, agent, &item)
}
