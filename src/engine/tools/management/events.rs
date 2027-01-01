//! Local management of a continuing interest, scoped by the receiving Run.
use super::*;
use crate::catalog::oi_events::event_decision;

pub(super) async fn ingress(app: &App, actor: &Value, run: &Value, args: &Value) -> Result<Value> {
    let mut view = catalog(app.catalog.event_sources(actor, args).await)?;
    let enabled = run["agent_snapshot"]["work_mode"] == "matter";
    let rows = app
        .db
        .work_matters(s(run, "owner")?, s(run, "agent_id")?, s(run, "session_id")?)?;
    let claimed = enabled
        && objects(&rows).iter().any(|m| {
            m["session_id"] == run["session_id"]
                && m["reception"] != true
                && !matches!(m["status"].as_str(), Some("paused" | "completed"))
        });
    view["can_bind_here"] = json!(claimed);
    if enabled && !claimed {
        view["claim"] = json!(
            "If receiving a new task call remote_agent_dispatch(operation=start_matter,placement=current,title,goal,evidence_refs=[]). An independent Session cannot bind a subscription."
        );
    }
    view["next"] = json!(if enabled {
        "Choose the exact item. Preview resource=matter operation=watch_event then apply plan_ref. For a new OIApp read oi.docs app=oi doc=publish-events. After oic load check this live catalog directly, not CLI status. No callback URL or RA credential required."
    } else {
        "New event subscriptions need a Matter. This Session can still follow its own async operations."
    });
    view["example"] = json!({"resource":"matter","operation":"watch_event","desired":{
        "connection":"<connection>","instance_ref":"<instance_ref>","event":"<event>","purpose":"<reason>",
        "once":true,"code":"return function(event) local p=event.payload; if p.item=='chosen' and p.ready then return 'wake' end return 'ignore' end",
        "samples":[{"item":"chosen","ready":true},{"item":"other","ready":true},{"item":"chosen","ready":false}],
        "expected_decisions":["wake","ignore","ignore"]
    }});
    view["test"] = json!(
        "Purpose describes intent only. Encode all conditions in Lua. Include a negative sample for each condition, varying one field at a time. Only the first wake consumes a once watch."
    );
    Ok(view)
}

// Preview can test concrete examples but cannot infer intent from free text.
fn preview_checks(
    schema: &Value,
    samples: &[Value],
    decisions: &[&str],
    expected: Option<&Value>,
) -> Result<Value> {
    if let Some(expected) = expected {
        if expected != &json!(decisions) {
            bail!(
                "Sample decisions were {decisions:?} in order. Check code and expected_decisions before subscribing."
            )
        }
    }
    let unvaried = schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .filter(|k| samples.iter().all(|s| s.get(*k) == samples[0].get(*k)))
        .take(16)
        .collect::<Vec<_>>();
    Ok(json!({"unvaried_fields":unvaried,
        "tested_wake":decisions.contains(&"wake"),
        "tested_non_wake":decisions.iter().any(|d| *d!="wake")}))
}

pub(super) async fn manage(
    app: &App,
    actor: &Value,
    run: &Value,
    action: &str,
    key: &str,
    args: &Value,
    expected: &Value,
) -> Result<Value> {
    let owner = s(run, "owner")?;
    let aid = s(run, "agent_id")?;
    let sid = s(run, "session_id")?;
    if run["agent_snapshot"]["work_mode"] != "matter" {
        bail!("Matter mode required")
    }
    let rows = app.db.work_matters(owner, aid, sid)?;
    let here = catalog(Catalog::inspect_matters(&rows, sid, &json!({"view":"get"})))?;
    if here["reception"] == true {
        bail!(
            "Claim this task first via remote_agent_dispatch operation=start_matter placement=current"
        )
    }
    let mid = s(&here, "matter_id")?;
    if action == "control" {
        let op = s(args, "operation")?
            .strip_suffix("_watch")
            .context("Expected watch control")?;
        return Ok(app.db.control_watch(
            owner,
            aid,
            mid,
            s(args, "watch_id")?,
            op,
            args["expected_revision"]
                .as_i64()
                .context("Expected watch revision")?,
        )?);
    }
    let d = &args["desired"];
    let supported = [
        "connection",
        "instance_ref",
        "event",
        "purpose",
        "once",
        "code",
        "samples",
        "expected_decisions",
        "watch_id",
        "expected_revision",
    ];
    if !d
        .as_object()
        .is_some_and(|m| m.keys().all(|key| supported.contains(&key.as_str())))
    {
        bail!("Use desired fields {supported:?}. Inspect view=ingress for an example.")
    }
    let purpose = s(d, "purpose")?.trim();
    if purpose.is_empty() || purpose.len() > 1024 {
        bail!("A short purpose is required")
    }
    let once = d
        .get("once")
        .unwrap_or(&Value::Bool(true))
        .as_bool()
        .context("once must be boolean")?;
    let code = match d.get("code") {
        None => "return function(event) return 'wake' end",
        Some(v) => v.as_str().context("code must be Lua")?,
    };
    let source = catalog(app.catalog.watch_source(actor, d).await)?;
    let samples = d.get("samples").unwrap_or(&source["schema"]["examples"]);
    let samples = samples
        .as_array()
        .filter(|a| (1..=16).contains(&a.len()))
        .context(
            "Include desired.samples with 1 to 16 sample payloads matching the event schema",
        )?;
    let mut decisions = Vec::new();
    for sample in samples {
        let fact =
            json!({"instance_ref":source["instance_ref"],"event":source["event"],"payload":sample});
        decisions.push(catalog(event_decision(code, &source["schema"], &fact))?);
    }
    let checks = preview_checks(
        &source["schema"],
        samples,
        &decisions,
        d.get("expected_decisions"),
    )?;
    let mut config = source;
    config["purpose"] = purpose.into();
    config["once"] = once.into();
    config["code"] = code.into();
    config["event_revision"] = config["revision"].clone();
    config["matter_id"] = mid.into();
    config["matter_revision"] = here["revision"].clone();
    if d.get("watch_id").is_some() || d.get("expected_revision").is_some() {
        let prior = app.db.watch_status(owner, aid, mid, s(d, "watch_id")?)?;
        if prior["revision"] != d["expected_revision"] {
            bail!("Watch changed. Inspect watches first")
        }
        if ["connection", "instance_ref", "event", "event_revision"]
            .iter()
            .any(|k| prior[*k] != config[*k])
        {
            bail!(
                "Source or contract changed. Reconcile the gap, stop this watch and create a new one."
            )
        }
        config["watch_id"] = d["watch_id"].clone();
        config["expected_revision"] = prior["revision"].clone();
    }
    let digest = Catalog::fingerprint(&config);
    if action == "preview" {
        let plan = json!({"request":args,"hash":digest});
        let reference = catalog(app.catalog.management_plan(run, &plan))?;
        return Ok(
            json!({"plan_ref":reference,"status":"ready","decisions":decisions,"once":once,"purpose":purpose,"matter_id":mid,
            "checks":checks,"next":"Check unvaried fields against the task. If an item or other condition is untested, preview with a counterexample before applying. Apply plan_ref to subscribe. Only 'listening' confirms the stream."}),
        );
    }
    if &digest != expected {
        bail!("Matter or event source changed. Preview again.")
    }
    let mut result = app.db.install_watch(run, key, &config)?;
    for _ in 0..30 {
        if result["status"] != "connecting" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        result = app
            .db
            .watch_status(owner, aid, mid, s(&result, "watch_id")?)?;
    }
    result["next"] = json!(match result["status"].as_str() {
        Some("listening") =>
            "Active. Yield with matter status waiting_event. No polling, timer or additional subscription needed.",
        Some("fulfilled") => "Already matched. The receipt is in the Matter inbox.",
        _ =>
            "Not confirmed. Inspect resource=matter view=watches before reporting success. Do not create a duplicate.",
    });
    catalog(app.catalog.record_management_result(owner, key, &result))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untested_fields_are_visible_and_wrong_decisions_have_no_plan() {
        let schema = json!({"properties":{"item":{},"ready":{}}});
        let samples = [
            json!({"item":"a","ready":true}),
            json!({"item":"a","ready":false}),
        ];
        let checks = preview_checks(&schema, &samples, &["wake", "ignore"], None).unwrap();
        assert_eq!(checks["unvaried_fields"], json!(["item"]));
        assert_eq!(checks["tested_non_wake"], true);
        let expected = json!(["wake", "ignore"]);
        assert!(preview_checks(&schema, &samples, &["wake", "wake"], Some(&expected)).is_err());
        assert!(preview_checks(&schema, &samples, &["wake", "ignore"], Some(&expected)).is_ok());
    }
}
