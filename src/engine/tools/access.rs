use super::*;

pub(super) fn execute(app: &App, w: &Work, call: &Value) -> Result<Value> {
    let run = &w.run;
    let cid = s(call, "id")?;
    if call["tool_id"] == "discover_capabilities" {
        return app
            .catalog
            .discover_capabilities(run, call["arguments"]["query"].as_str().unwrap_or(""))
            .map_err(anyhow::Error::msg);
    }
    let session = app
        .db
        .get(s(run, "owner")?, "session", s(run, "session_id")?)?;
    let (review, selection, receipt) = app
        .catalog
        .access_plan(run, &session, call)
        .map_err(anyhow::Error::msg)?;
    if call["access_review"].is_object() && call["access_review"] != review {
        bail!("Access request expired because the target or permission changed")
    }
    if review["needs_admin"] == true {
        if call["status"] != "approved" {
            app.db.update_call(
                w,
                "tool_call",
                cid,
                json!({"status":"awaiting_approval","access_review":review}),
            )?;
            return Ok(pending(cid));
        }
        if call["approval_decision"]["allow"] != true || call["access_review"] != review {
            bail!("The requested action has not been approved")
        }
    }
    let saved = app
        .db
        .commit_context_refresh(w, cid, &session, Some(&selection), receipt)?;
    Ok(result_of(&saved))
}
