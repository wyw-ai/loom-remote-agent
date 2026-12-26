use super::*;

impl Store {
    /// Only the Run's current Chat receipt can associate a request with a room.
    /// An Agent, Session or Matter can be active in more than one conversation.
    pub(crate) fn access_requests(
        &self,
        owner: &str,
        agent_id: Option<&str>,
        chat_scope: Option<&str>,
    ) -> Result<Value> {
        self.read(|c| {
            let stmt = c.prepare(
                "SELECT a.doc, r.doc FROM objects a
                 JOIN objects r ON r.owner=a.owner AND r.kind='run' AND r.id=a.parent
                 WHERE a.owner=?1 AND a.kind='tool_call'
                   AND json_extract(a.doc,'$.tool_id')='request_access'
                   AND json_extract(a.doc,'$.status') IN ('awaiting_approval','pending_approval')
                   AND (?2 IS NULL OR json_extract(r.doc,'$.agent_id')=?2)
                 ORDER BY a.seq",
            )?;
            let rows = stmt.query_map(params![owner, agent_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut requests = vec![];
            for row in rows {
                let (call, run) = row?;
                let call: Value = serde_json::from_str(&call)?;
                let run: Value = serde_json::from_str(&run)?;
                if delivery::terminal(&run["status"])
                    || run["id"] != call["run_id"]
                    || !call["access_review"].is_object()
                {
                    continue;
                }
                let address = match (run["chat_event_id"].as_str(), run["matter_id"].as_str()) {
                    (Some(event), Some(matter)) => chat::return_address(
                        c,
                        owner,
                        &json!({"event_id":event,"matter_id":matter}),
                    )?,
                    _ => None,
                };
                let scope = address.as_ref().and_then(|a| a["scope_id"].as_str());
                if chat_scope.is_some() && scope != chat_scope {
                    continue;
                }
                // Exclude the tool directory, Agent snapshot and unrelated conversation data.
                let mut item = json!({
                    "id":call["id"], "agent_id":run["agent_id"], "session_id":run["session_id"],
                    "run_id":run["id"], "arguments":call["arguments"], "access_review":call["access_review"],
                });
                if let Some(scope) = scope {
                    item["chat_scope"] = json!(scope);
                }
                requests.push(item);
            }
            Ok(Value::Array(requests))
        })
    }
}

#[test]
fn pending_requests_are_bound_to_the_owning_run_and_chat_receipt() -> Result<()> {
    let db = Store::open(":memory:")?;
    let (_, _, work) = tests::setup(&db);
    let mut binding = db.chat_binding("lab", "u", "a:reader")?;
    db.chat_bound(&binding, true)?;
    binding.bound = true;
    let request = |work: &Work| {
        db.record_call(
            work,
            "tool_call",
            json!({"tool_id":"request_access","status":"awaiting_approval",
              "arguments":{"actions":["write_file"],"ref":"desktop","reason":"save"},
              "chat_scope":"wrong","agent_id":"wrong","directory":["private"],
              "access_review":{"scope":"run","ref":"desktop","actions":["write_file"]}}),
        )
    };
    let local = request(&work)?;
    db.record_call(
        &work,
        "tool_call",
        json!({"tool_id":"other","status":"awaiting_approval"}),
    )?;
    let chat = |scope: &str| -> Result<Value> {
        let prior = db.chat_progress(&binding, scope)?;
        let mut next = prior.clone();
        next.seen += 1;
        let event = json!({"source":"chat","type":"chat.message_received","message_id":scope,
            "content":"save","author":"C","audience":"v1"});
        assert!(db.chat_admit(&binding, scope, &prior, &mut next, Some(event), None)?);
        request(&db.claim("chat", 120)?.unwrap())
    };
    let group = chat("group")?;
    let dm = chat("private")?;
    assert_eq!(db.access_requests("other", None, None)?, json!([]));
    assert_eq!(db.access_requests("u", Some("wrong"), None)?, json!([]));
    assert_eq!(db.access_requests("u", None, Some("wrong"))?, json!([]));
    let all = db.access_requests("u", Some("reader"), None)?;
    assert_eq!(all.as_array().unwrap().len(), 3);
    assert_eq!(all[0]["id"], local["id"]);
    assert!(all[0].get("chat_scope").is_none());
    for (scope, call) in [("private", dm), ("group", group)] {
        let list = db.access_requests("u", Some("reader"), Some(scope))?;
        assert_eq!(list.as_array().unwrap().len(), 1);
        let row = &list[0];
        assert_eq!(row["id"], call["id"]);
        assert_eq!(row["chat_scope"], scope);
        assert_eq!(row["agent_id"], "reader");
        assert_eq!(row["arguments"], call["arguments"]);
        assert!(row.get("directory").is_none());
        db.decide_approval("u", field(row, "id")?, "u", false, None, &row["arguments"], scope)?;
        assert_eq!(db.access_requests("u", None, Some(scope))?, json!([]));
    }
    db.finish(&work, "completed", json!({}))?;
    assert_eq!(db.access_requests("u", None, None)?, json!([]));
    Ok(())
}
