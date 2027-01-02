//! Conversations use the stored user event or authenticated adapter event.
//! The model interprets the user's words. Only the original conversation can
//! supply the next decision, and an event can settle at most one request.
use super::*;

// Always load the persisted event. Current input can only point to a message,
// never supply its source stamp, conversation or original words.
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
    if event["_behavior_input"] == true
        && event["content"]
            .as_str()
            .is_some_and(|v| !v.trim().is_empty())
    {
        return Ok(Some(
            json!({"source": event["source"].as_str().unwrap_or("user"),
            "conversation":run["session_id"],"event":eid,"message":eid,"single":true,"native":true,
            "may_manage":login_authority::can_manage(c,field(run,"owner")?,&event)?}),
        ));
    }
    let m = &event["metadata"];
    if !event["_trusted_origin"].is_string()
        || event["source"] != event["_trusted_origin"]
        || !m["conversation_id"].is_string()
    {
        return Ok(None);
    }
    if !event["content"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return Ok(None);
    }
    Ok(Some(json!({
        "source": event["source"], "conversation": m["conversation_id"],
        "event": eid, "message": event["source_event_id"].as_str().unwrap_or(eid),
        "single": m.get("messages").is_none_or(|n| n == 1)
    })))
}

// A reply must postdate the initiating message, even when both have the same
// second-resolution timestamp. A redelivery of that message is not a reply.
fn follows(c: &Connection, owner: &str, o: &Value, pending: &Value) -> Result<bool> {
    let Some(previous) = pending["event"].as_str() else {
        return Ok(false);
    };
    if o["source"] != pending["source"] || o["conversation"] != pending["conversation"] {
        return Ok(false);
    }
    let first = load(c, owner, "event", previous)?;
    if first["source_event_id"] == o["message"] {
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
    if o["single"] != true {
        return Err(conflict("wait for a single, unambiguous reply"));
    }
    if let Some(row) = pending
        && !follows(c, owner, o, row)?
    {
        return Err(conflict(
            "reply must follow this request in its original conversation",
        ));
    }
    // A native event can be forwarded to another Matter without becoming
    // a second user decision. Adapter message IDs are local to their chat.
    let proof = if o["native"] == true {
        digest(&json!([owner, o["source"], o["event"]]))
    } else {
        digest(&json!([
            owner,
            o["source"],
            o["conversation"],
            o["message"]
        ]))
    };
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

    fn message(id: &str) -> Value {
        json!({"source":"link", "_trusted_origin":"link","source_event_id":id,
               "content":"请按这个意思办","metadata":{"conversation_id":"room"}})
    }

    fn input(c: &Connection, body: Value) -> Result<Value> {
        let e = create_event(c, "u", body)?;
        Ok(json!({"owner":"u","input":{"id":e["id"]}}))
    }

    #[test]
    fn channel_decisions_come_from_durable_input_not_model_arguments() -> Result<()> {
        let db = Store::open(":memory:")?;
        db.tx(|c| {
            let mut other = message("missing");
            other.as_object_mut().unwrap().remove("_trusted_origin");
            let mut run = input(c, other)?;
            run["input"]["_trusted_origin"] = "link".into();
            assert!(origin(c, &run)?.is_none());
            let mut mixed = message("batch");
            mixed["metadata"]["messages"] = 2.into();
            let entry = origin(c, &input(c, mixed)?)?.unwrap();
            assert!(claim_evidence(c, "u", &entry, None, "r").is_err());
            Ok(())
        })
    }

    #[test]
    fn forwarding_a_native_reply_cannot_authorize_a_second_decision() -> Result<()> {
        let db = Store::open(":memory:")?;
        db.tx(|c| {
            let mut run = input(
                c,
                json!({"source":"user","_behavior_input":true,"content":"yes"}),
            )?;
            run["session_id"] = "first".into();
            let first = origin(c, &run)?.unwrap();
            claim_evidence(c, "u", &first, None, "one")?;
            run["session_id"] = "second".into();
            let second = origin(c, &run)?.unwrap();
            assert!(claim_evidence(c, "u", &second, None, "two").is_err());
            Ok(())
        })
    }

    #[test]
    fn only_later_replies_in_this_conversation_can_be_claimed_once() -> Result<()> {
        let db = Store::open(":memory:")?;
        db.tx(|c| {
            let event =
                |name| -> Result<Value> { Ok(origin(c, &input(c, message(name))?)?.unwrap()) };
            let old = event("old")?;
            let start = event("request")?;
            let duplicate = event("request")?;
            let reply = event("reply")?;
            let pending = json!({"source":"link","conversation":"room","event":start["event"]});
            for wrong in [&old, &start, &duplicate] {
                assert!(claim_evidence(c, "u", wrong, Some(&pending), "d").is_err());
            }
            for k in ["source", "conversation"] {
                let mut other = pending.clone();
                other[k] = "different".into();
                assert!(claim_evidence(c, "u", &reply, Some(&other), "d").is_err());
            }
            claim_evidence(c, "u", &reply, Some(&pending), "d")?;
            assert!(claim_evidence(c, "u", &event("reply")?, None, "other").is_err());
            claim_evidence(c, "u", &event("ban")?, None, "direct")?;
            Ok(())
        })
    }
}
