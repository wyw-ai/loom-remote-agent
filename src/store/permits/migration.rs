//! Convert only unanswered, single-tool native reviews. The resumed Run
//! receives a pending proposal, never an approval or an executed tool.
use super::*;

pub(in crate::store) fn migrate_native_questions(c: &Connection) -> Result<()> {
    if c.execute(
        "INSERT INTO instance_settings(name,value) VALUES('native_tool_questions_v1','1') ON CONFLICT(name) DO NOTHING",
        [],
    )? == 0 {
        return Ok(());
    }
    let calls = fetch_many(c, "SELECT a.doc FROM objects a JOIN objects r ON r.owner=a.owner AND r.kind='run' AND r.id=a.parent
        WHERE a.kind='tool_call' AND json_extract(a.doc,'$.tool_id')='remote_agent.access'
        AND json_extract(a.doc,'$.status')='awaiting_approval' AND json_extract(r.doc,'$.status')='waiting'", [])?;
    for mut call in calls {
        let owner = field(&call, "owner")?.to_owned();
        let mut run = load(c, &owner, "run", field(&call, "run_id")?)?;
        let review = &call["access_review"];
        if call["entry"] != "direct"
            || !call["approval_decision"].is_null()
            || review["needs_admin"] != true
            || review["members"].as_array().is_none_or(|v| v.len() != 1)
            || run["waiting_for"] != json!([call["id"]])
            || run["pending_batch"]
                .as_array()
                .is_none_or(|v| v.len() != 1 || v[0]["id"] != call["id"])
        {
            continue;
        }
        let Some(mut proposal) = origin(c, &run)? else {
            continue;
        };
        if proposal["native"] != true || proposal["source"] != "user" {
            continue;
        }
        let agent = field(&run, "agent_id")?;
        proposal["session_id"] = run["session_id"].clone();
        if rows(c, &owner, agent)?
            .iter()
            .any(|row| same_context(row, &run, &proposal))
        {
            continue;
        }
        let mut receipt = request_tool(c, &owner, agent, review, &proposal)?;
        if receipt["pending"] != true || !receipt["request_id"].is_string() {
            continue;
        }
        receipt.as_object_mut().unwrap().remove("id");
        receipt["next"] = json!(
            "Ask for this ongoing permission in the original conversation now. Explain the tool and purpose briefly, send the question, and wait for the user's reply. No approval page is needed."
        );
        call["status"] = json!("completed");
        call["result"] = receipt;
        save(c, "tool_call", &call)?;
        work::queue_awakened(c, &mut run)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_turns_one_unanswered_native_review_into_a_question_once() -> Result<()> {
        let db = Store::open(":memory:")?;
        let (sid, _, old) = crate::store::tests::setup(&db);
        db.finish(&old, "completed", json!({}))?;
        let e = db.post_event(
            "u",
            json!({"type":"user.message","source":"user","content":"check","_behavior_input":true}),
            None,
        )?;
        db.deliver("u",field(&e,"id")?,json!({"target":{"session_id":sid},"action":"start_run","agent_snapshot":{"id":"reader","revision":12}}),None)?;
        let job = db.claim("test", 120)?.unwrap();
        let tool = db.record_call(&job,"tool_call",json!({"tool_id":"remote_agent.access","entry":"direct","status":"awaiting_approval",
            "access_review":{"ref":"files","members":["read"],"needs_admin":true,"reason":"check"}}))?;
        let id = field(&tool, "id")?;
        db.finish(
            &job,
            "waiting",
            json!({"waiting_for":[id],"pending_batch":[{"id":id}]}),
        )?;
        db.tx(|c| {
            c.execute(
                "DELETE FROM instance_settings WHERE name='native_tool_questions_v1'",
                [],
            )?;
            migrate_native_questions(c)?;
            migrate_native_questions(c)
        })?;
        let resumed = db.claim("after", 120)?.unwrap();
        assert_eq!(resumed.run["id"], job.run["id"]);
        let call = db.get("u", "tool_call", id)?;
        assert_eq!(call["status"], "completed");
        assert_eq!(call["result"]["status"], "ask");
        let pending = db.reply_context(&resumed.run)?.pending;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["request_id"], call["result"]["request_id"]);
        assert!(
            db.channel_decision(
                &resumed.run,
                &json!({"operation":"allow","request_id":pending[0]["request_id"]}),
                "self"
            )
            .is_err()
        );
        Ok(())
    }
}
