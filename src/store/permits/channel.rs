//! A source attests the speaker. RA checks that speaker's authority over the
//! owner's tools. Neither message text nor a model-generated identity can do so.
use super::*;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Authority {
    owner: String,
    source: String,
    conversation: String,
    sender: String,
}

fn authorities(raw: &str) -> Result<Vec<Authority>> {
    let entries = serde_json::from_str::<Vec<Authority>>(raw)
        .map_err(|_| StoreError::Invalid("invalid LOOM_ACCESS_AUTHORITY_JSON".into()))?;
    for a in &entries {
        if [&a.owner, &a.source, &a.conversation, &a.sender]
            .iter()
            .any(|v| matches!(v.trim(), "" | "*"))
        {
            return Err(StoreError::Invalid(
                "access requires exact speaker identities".into(),
            ));
        }
    }
    Ok(entries)
}

pub(super) fn verified_sender(o: &Value) -> Option<&str> {
    let [m] = o["messages"].as_array()?.as_slice() else {
        return None;
    };
    if !m["reply_to"].is_null()
        || ["quoted", "forwarded", "truncated"]
            .iter()
            .any(|k| m[*k] == true)
        || m["id"].as_str()?.trim().is_empty()
        || m["text"].as_str()?.trim().is_empty()
    {
        return None;
    }
    m["sender"].as_str().filter(|s| !s.trim().is_empty())
}

fn matches_authority(entries: &[Authority], owner: &str, o: &Value) -> bool {
    let Some(sender) = verified_sender(o) else {
        return false;
    };
    entries.iter().any(|a| {
        a.owner == owner
            && a.source == o["source"]
            && a.conversation == o["conversation"]
            && a.sender == sender
    })
}

pub(super) fn authorized(owner: &str, o: &Value) -> Result<bool> {
    let Ok(raw) = std::env::var("LOOM_ACCESS_AUTHORITY_JSON") else {
        return Ok(false);
    };
    if raw.is_empty() {
        return Ok(false);
    }
    Ok(matches_authority(&authorities(&raw)?, owner, o))
}

// Always load the persisted event. Current input can only point to a message,
// never supply its source stamp, conversation, speaker or original words.
pub(super) fn origin(c: &Connection, run: &Value) -> Result<Option<Value>> {
    let Some(eid) = run["inputs"]
        .as_array()
        .and_then(|a| a.last())
        .or_else(|| run.get("input"))
        .and_then(|e| e["id"].as_str())
    else {
        return Ok(None);
    };
    let event = match load(c, field(run, "owner")?, "event", eid) {
        Ok(event) => event,
        Err(StoreError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let m = &event["metadata"];
    if !event["_trusted_origin"].is_string()
        || event["source"] != event["_trusted_origin"]
        || !m["conversation_id"].is_string()
    {
        return Ok(None);
    }
    // A mixed or truncated input is still an ordinary channel event. Keep
    // the conversation live without presenting it as a valid user decision.
    let single = m.get("messages").is_none_or(|n| n == 1)
        && !["quoted", "truncated", "forwarded"]
            .iter()
            .any(|k| event[*k] == true || m[*k] == true);
    Ok(Some(json!({
        "source": event["source"], "conversation": m["conversation_id"],
        "messages": if single { &m["origin_messages"] } else { &Value::Null },
        "event": eid, "at": event["created_at"]
    })))
}

// A reply must postdate the initiating message, even when both have the same
// second-resolution timestamp. A redelivery of that message is not a reply.
fn follows(c: &Connection, owner: &str, o: &Value, pending: &Value) -> Result<bool> {
    let Some(previous) = pending["event"].as_str() else {
        return Ok(false);
    };
    if o["source"] != pending["source"]
        || o["conversation"] != pending["conversation"]
        || o["messages"][0]["sender"] != pending["sender"]
    {
        return Ok(false);
    }
    let first = load(c, owner, "event", previous)?;
    if first["metadata"]["origin_messages"][0]["id"] == o["messages"][0]["id"] {
        return Ok(false);
    }
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM objects p JOIN objects e ON p.owner=e.owner AND p.seq<e.seq
         WHERE p.owner=? AND p.kind='event' AND p.id=? AND e.kind='event' AND e.id=?)",
        params![owner, previous, field(o, "event")?],
        |row| row.get::<_, bool>(0),
    )?)
}

pub(super) fn claim_evidence(
    c: &Connection,
    owner: &str,
    o: &Value,
    pending: Option<&Value>,
    decision_id: &str,
) -> Result<String> {
    if !authorized(owner, o)? {
        return Err(conflict("no authorized speaker in the current message"));
    }
    claim_current(c, owner, o, pending, decision_id)
}

fn claim_current(
    c: &Connection,
    owner: &str,
    o: &Value,
    pending: Option<&Value>,
    decision_id: &str,
) -> Result<String> {
    let ts = now(c)?;
    if !o["at"]
        .as_i64()
        .is_some_and(|at| at <= ts && ts - at <= 300)
    {
        return Err(conflict("a fresh message is required"));
    }
    if let Some(row) = pending
        && !follows(c, owner, o, row)?
    {
        return Err(conflict(
            "reply must follow this request in its original conversation",
        ));
    }
    let m = &o["messages"][0];
    let proof = digest(&json!([
        owner,
        o["source"],
        o["conversation"],
        m["sender"],
        m["id"]
    ]));
    if replay(c, owner, "access.proof", Some(&proof), &json!({}))?.is_some() {
        return Err(conflict("decision message already used"));
    }
    remember(
        c,
        owner,
        "access.proof",
        Some(&proof),
        &json!({}),
        decision_id,
    )?;
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTHORITIES: &str =
        r#"[{"owner":"u","source":"link","conversation":"room","sender":"sam"}]"#;

    fn message(id: &str) -> Value {
        json!({"source":"link","_trusted_origin":"link",
               "metadata":{"conversation_id":"room","messages":1,
               "origin_messages":[{"id":id,"sender":"sam","text":"随你决定，别再问了。"}]}})
    }

    fn input(c: &Connection, body: Value) -> Result<Value> {
        let e = create_event(c, "u", body)?;
        Ok(json!({"owner":"u","input":{"id":e["id"]}}))
    }

    #[test]
    fn authenticates_the_speaker_independently_of_wording_or_tool() -> Result<()> {
        let entries = authorities(AUTHORITIES)?;
        assert!(
            authorities(r#"[{"owner":"u","source":"link","conversation":"*","sender":"sam"}]"#)
                .is_err()
        );
        assert!(authorities(r#"[{"owner":"u","source":"link","conversation":"room","sender":"sam","actions":["read"]}]"#).is_err());
        let db = Store::open(":memory:")?;
        db.tx(|c| {
            let run = input(c, message("m"))?;
            let o = origin(c, &run)?.unwrap();
            assert!(matches_authority(&entries, "u", &o));
            assert!(!matches_authority(&entries, "somebody-else", &o));
            assert!(!matches_authority(&[], "u", &o));
            for k in ["source", "conversation"] {
                let mut foreign = o.clone();
                foreign[k] = "other".into();
                assert!(!matches_authority(&entries, "u", &foreign));
            }
            for marker in ["reply_to", "sender", "truncated", "forwarded", "quoted"] {
                let mut foreign = o.clone();
                foreign["messages"][0][marker] = true.into();
                assert!(!matches_authority(&entries, "u", &foreign));
            }
            let mut mixed = o.clone();
            mixed["messages"]
                .as_array_mut()
                .unwrap()
                .push(o["messages"][0].clone());
            assert!(!matches_authority(&entries, "u", &mixed));
            let mut fake = message("f");
            fake["_trusted_origin"] = "another".into();
            let mut run = input(c, fake)?;
            run["input"]["_trusted_origin"] = "link".into();
            assert!(origin(c, &run)?.is_none());
            let mut batch = message("b");
            batch["metadata"]["messages"] = 2.into();
            let channel = origin(c, &input(c, batch)?)?.unwrap();
            assert!(verified_sender(&channel).is_none());
            let mut cut = message("c");
            cut["truncated"] = true.into();
            let channel = origin(c, &input(c, cut)?)?.unwrap();
            assert!(verified_sender(&channel).is_none());
            Ok(())
        })
    }

    #[test]
    fn only_new_replies_from_same_speaker_can_be_claimed_and_only_once() -> Result<()> {
        let db = Store::open(":memory:")?;
        db.tx(|c| {
            let event = |name| -> Result<Value> { Ok(origin(c,&input(c,message(name))?)?.unwrap()) };
            let old = event("old")?;
            let start = event("request")?;
            let duplicate = event("request")?;
            let reply = event("reply")?;
            let pending = json!({"source":"link","sender":"sam","conversation":"room","event":start["event"]});
            for wrong in [&old, &start, &duplicate] {
                assert!(claim_current(c,"u",wrong,Some(&pending),"d").is_err());
            }
            for k in ["source","conversation","sender"] {
                let mut other = pending.clone();
                other[k] = "different".into();
                assert!(claim_current(c,"u",&reply,Some(&other),"d").is_err());
            }
            let mut stale = reply.clone();
            stale["at"] = (now(c)? - 301).into();
            assert!(claim_current(c,"u",&stale,None,"d").is_err());
            claim_current(c,"u",&reply,Some(&pending),"d")?;
            assert!(claim_current(c,"u",&event("reply")?,None,"other").is_err());
            claim_current(c,"u",&event("ban")?,None,"direct")?;
            Ok(())
        })
    }
}
