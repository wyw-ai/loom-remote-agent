//! Goal continuation belongs to the current Run. A Matter can instead yield
//! to its next input or arrange a different Run, even without the Goal plugin.
use super::*;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct MatterState(Value);

impl MatterState {
    pub(super) fn read(app: &App, work: &Work) -> Result<Self> {
        Ok(Self(app.db.goal_matter_state(work)?))
    }

    fn waiting(&self) -> bool {
        self.arranged()
            || self.0["waiting"] == true
            || matches!(
                self.0["status"].as_str(),
                Some("waiting_user" | "waiting_event")
            )
            || self.0["next"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
    }

    fn stopped(&self) -> bool {
        self.0["status"] == "paused" || self.0["transferred"] == true
    }

    pub(super) fn closed(&self) -> bool {
        matches!(self.0["status"].as_str(), Some("paused" | "completed"))
    }

    pub(super) fn held(&self) -> bool {
        self.waiting() || self.stopped() || self.0["status"] == "completed"
    }

    pub(super) fn policy(
        &self,
        app: &App,
        run: &Value,
        budget_exhausted: bool,
    ) -> Result<Option<Value>> {
        app.catalog
            .goal_strategy(&json!({
                "completed":run["goal_completed"] == true || self.0["status"] == "completed",
                "cancelled":run["status"] == "cancelled" || self.stopped(),
                "budget_exhausted":budget_exhausted,
                "unrecoverable":run["status"] == "failed",
                "waiting":run["progress_requested"] == true || self.waiting()
            }))
            .map_err(anyhow::Error::msg)
    }

    pub(super) fn arranged(&self) -> bool {
        self.0["arranged"] == true
    }

    pub(super) fn managed(&self) -> bool {
        self.0["managed"] == true
    }

    pub(super) fn private_review(&self) -> bool {
        self.0["private_review"] == true
    }

    // Only the current Run's committed arrangement can end a tool batch.
    // Neither an assistant draft nor a raw receipt is a public progress report.
    pub(super) fn yield_arranged(&self, run: &Value, patch: &mut Value) -> bool {
        if !self.arranged()
            || patch["pending_batch"].is_array()
            || !run["delivery_contract"]["target"].is_null()
            || run["result_schema"].is_object()
        {
            return false;
        }
        patch["next_reason"] = Value::Null;
        patch["waiting_for"] = json!([]);
        if let Some(report) = self.0["report"].as_str().filter(|s| !s.trim().is_empty()) {
            patch["output"] = report.into();
        } else {
            patch["matter_yield"] = true.into();
        }
        true
    }
}

// The owner may have closed the Matter while the model was working. In that
// case recover calls already admitted by an earlier worker, but do not start
// other operations from this answer. Key by the host's batch position, not
// the provider ID (which is reusable across turns).
pub(super) fn recovery_only(
    app: &App,
    work: &Work,
) -> Result<Option<std::collections::HashSet<String>>> {
    let run = &work.run;
    if !run["matter_id"].is_string() || !MatterState::read(app, work)?.closed() {
        return Ok(None);
    }
    let calls = app
        .db
        .list(s(run, "owner")?, "tool_call", Some(s(run, "id")?))?;
    Ok(Some(
        calls
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["step"] == run["step"])
            .filter_map(|c| c["call_key"].as_str().map(str::to_owned))
            .collect(),
    ))
}

// Assess completion after the other calls in this batch. A sibling can park
// the Run, change Matter status, or arrange the next turn in either order.
pub(super) fn record_completion(
    transcript: &mut Vec<Value>,
    requests: Vec<(&str, Value)>,
    allowed: bool,
) -> Option<String> {
    let mut evidence = None;
    for (id, value) in requests {
        let content = if !allowed {
            "Completion not recorded. This goal cannot be completed while work is pending or on hold.".to_owned()
        } else if evidence.is_some() {
            "Completion already recorded.".to_owned()
        } else if let Some(text) = value.as_str().filter(|s| !s.trim().is_empty()) {
            evidence = Some(text.to_owned());
            format!("Completion recorded: {text}")
        } else {
            "Completion not recorded. Provide non-empty evidence for the completion condition."
                .to_owned()
        };
        transcript.push(json!({"role":"tool","tool_call_id":id,"content":content}));
    }
    evidence
}
