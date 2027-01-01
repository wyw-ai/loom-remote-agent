use super::*;
use crate::engine::recovery_tests::open_app;
use axum::{Json, Router, routing::post};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

fn tool(name: &str, args: Value) -> Value {
    json!({"id":name,"type":"function","function":{"name":name,"arguments":args.to_string()}})
}

fn claim(with_goal: bool) -> Value {
    let mut args =
        json!({"operation":"start_matter","title":"Tests","goal":"Run checks","evidence_refs":[]});
    if with_goal {
        args["completion_condition"] = "All checks passed".into();
    }
    json!([tool("remote_agent_dispatch", args)])
}

// Use the ordinary provider, lease, tool and finish paths. Limit the number
// of steps to the script so a runaway Goal fails instead of hanging the test.
async fn exercise(script: Vec<Value>, plugin: bool) -> Result<(Value, Value, Vec<Value>)> {
    let home = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut app = open_app(
        home.path(),
        &format!("http://{}/v1", listener.local_addr()?),
    );
    app.db = app.db.with_catalog(app.catalog.clone())?;
    if !plugin {
        app.catalog
            .manage("u", true, "PATCH", "plugins/goal", json!({"enabled":false}))
            .await
            .map_err(anyhow::Error::msg)?;
    }
    app.catalog
        .create_agent(
            "u",
            false,
            json!({"id":"worker","model":"fixture","work_mode":"matter"}),
        )
        .map_err(anyhow::Error::msg)?;
    let receipt = app.db.post_work(
        "u",
        "worker",
        &json!({"content":"Check the release"}),
        "start",
        Some(8),
    )?;
    let steps = script.len();
    let replies = Arc::new(Mutex::new(script.into_iter()));
    let db = app.db.clone();
    let mid = s(&receipt, "matter_id")?.to_owned();
    let model = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let mut next = replies
                .lock()
                .unwrap()
                .next()
                .unwrap_or(json!("unexpected request"));
            if let Some(state) = next["owner_status"].as_str() {
                let m = db.matters("u", "worker", Some(&mid)).unwrap();
                db.set_matter_status("u", "worker", &mid, state, m["revision"].as_i64().unwrap())
                    .unwrap();
                next = next["answer"].take();
            }
            async move {
                let (reason, message) = if next.is_array() {
                    (
                        "tool_calls",
                        json!({"role":"assistant","content":null,"tool_calls":next}),
                    )
                } else {
                    ("stop", json!({"role":"assistant","content":next}))
                };
                Json(json!({"choices":[{"finish_reason":reason,"message":message}]}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    for _ in 0..steps {
        let Some(work) = app.db.claim("fixture", 60)? else {
            break;
        };
        assert_eq!(work.run["id"], receipt["run_id"]);
        step(&app, &work).await?;
    }
    server.abort();
    let rid = s(&receipt, "run_id")?;
    let run = app.db.get("u", "run", rid)?;
    let matter = app.db.matters("u", "worker", Some(s(&run, "matter_id")?))?;
    let calls = objects(&app.db.list("u", "model_call", Some(rid))?);
    assert_eq!(run["status"], "completed", "{}", run["transcript"]);
    assert_eq!(calls.len(), steps);
    Ok((run, matter, calls))
}

#[tokio::test]
async fn claim_continues_until_evidence_then_allows_one_text_report() -> Result<()> {
    let (run, matter, calls) = exercise(
        vec![
            claim(true),
            json!("First check passed"),
            json!([tool("goal_complete", json!({"evidence":"3 of 3 passed"}))]),
            json!("All checks passed."),
        ],
        true,
    )
    .await?;
    assert_eq!(calls[2]["reason"], "goal");
    assert_eq!(calls[3]["goal_policy"]["decision"], "stop");
    assert_eq!(calls[3]["tools"], json!([]));
    assert_eq!(run["goal_evidence"], "3 of 3 passed");
    assert_eq!(run["goal_completed"], true);
    assert_eq!(matter["status"], "completed");
    assert_eq!(matter["evidence"], run["goal_evidence"]);
    Ok(())
}

#[tokio::test]
async fn waiting_wins_over_parallel_completion_and_yields_to_user() -> Result<()> {
    let (run, matter, calls) = exercise(
        vec![
            claim(true),
            json!([
                tool("goal_complete", json!({"evidence":"premature"})),
                tool(
                    "remote_agent_control",
                    json!({"operation":"set_matter_status","status":"waiting_user"})
                )
            ]),
            json!("Which release?"),
        ],
        true,
    )
    .await?;
    assert_eq!(calls[2]["goal_policy"]["decision"], "wait");
    assert!(
        objects(&calls[2]["tools"])
            .iter()
            .any(|t| t["function"]["name"] == "send_direct_message")
    );
    assert!(
        !objects(&calls[2]["tools"])
            .iter()
            .any(|t| t["function"]["name"] == "goal_complete")
    );
    assert_eq!(run["output"], "Which release?");
    assert_eq!(run["goal_completed"], false);
    assert!(run["goal_evidence"].is_null());
    assert_eq!(matter["status"], "waiting_user");
    Ok(())
}

#[tokio::test]
async fn future_wakeup_does_not_close_the_current_exchange() -> Result<()> {
    let at = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let (run, matter, calls) = exercise(
        vec![
            claim(true),
            json!([tool(
                "set_wakeup",
                json!({"key":"next","at":at,"reason":"Check progress"})
            )]),
            json!([tool(
                "send_direct_message",
                json!({"to":"owner","content":"Check scheduled.","end_turn":true})
            )]),
        ],
        true,
    )
    .await?;
    assert_eq!(calls[2]["goal_policy"]["decision"], "wait");
    assert!(
        objects(&calls[2]["tools"])
            .iter()
            .any(|t| t["function"]["name"] == "send_direct_message")
    );
    assert_ne!(run["goal_completed"], true);
    assert_ne!(matter["status"], "completed");
    assert!(objects(&run["transcript"]).iter().any(|t| {
        t["role"] == "tool"
            && t["content"]
                .as_str()
                .is_some_and(|s| s.contains("message_id"))
    }));
    Ok(())
}

#[tokio::test]
async fn two_text_only_turns_yield_to_review_without_completion() -> Result<()> {
    let (run, matter, calls) = exercise(
        vec![
            claim(true),
            json!("I will check"),
            json!("Checks still pending"),
        ],
        true,
    )
    .await?;
    assert_eq!(calls[2]["reason"], "goal");
    assert_eq!(run["output"], "Checks still pending");
    assert_ne!(run["goal_completed"], true);
    assert!(run["goal_evidence"].is_null());
    assert_eq!(matter["status"], "active");
    assert_eq!(matter["needs_review"], true);
    Ok(())
}

#[tokio::test]
async fn live_pause_prevents_a_new_goal_turn_during_inference() -> Result<()> {
    let (run, matter, calls) = exercise(
        vec![
            claim(true),
            json!({"owner_status":"paused","answer":"First check passed"}),
        ],
        true,
    )
    .await?;
    assert_eq!(calls[1]["goal_policy"]["decision"], "continue");
    assert_eq!(run["output"], "First check passed");
    assert_ne!(run["goal_completed"], true);
    assert_eq!(matter["status"], "paused");
    Ok(())
}

#[tokio::test]
async fn pause_during_inference_closes_the_returned_tool_batch() -> Result<()> {
    let (run,matter,calls) = exercise(vec![
        claim(true),
        json!({"owner_status":"paused","answer":[tool("remote_agent_inspect",json!({"resource":"matter","view":"get"}))]}),
        json!("Paused."),
    ], true).await?;
    assert_eq!(matter["status"], "paused");
    assert!(
        run["transcript"][3]["content"]
            .as_str()
            .unwrap()
            .contains("did not run")
    );
    assert_eq!(calls[2]["goal_policy"]["decision"], "stop");
    assert_eq!(calls[2]["tools"], json!([]));
    Ok(())
}

#[tokio::test]
async fn arrangement_ends_the_tool_batch_with_or_without_a_goal() -> Result<()> {
    for (with_goal, plugin) in [(false, true), (true, true), (true, false)] {
        let mut args =
            json!({"operation":"arrange","next":"Recheck the release","after_seconds":60});
        if with_goal {
            args["report"] = "First check passed".into();
        }
        let (run, matter, calls) = exercise(
            vec![
                claim(with_goal),
                json!([tool("remote_agent_control", args)]),
            ],
            plugin,
        )
        .await?;
        assert_eq!(calls[1]["goal_policy"].is_object(), with_goal && plugin);
        assert_eq!(run["round"], 2);
        assert_eq!(run["transcript"][3]["role"], "tool");
        assert_eq!(matter["next"], "Recheck the release");
        assert_ne!(run["goal_completed"], true);
        if with_goal {
            assert_eq!(run["output"], "First check passed");
        } else {
            assert_eq!(run["matter_yield"], true);
            assert!(run["output"].is_null());
        }
    }
    Ok(())
}

#[test]
fn arrangement_never_skips_pending_work_or_delivery() {
    let state = MatterState(json!({"arranged":true,"report":"partial"}));
    let mut patch = json!({"pending_batch":[{"id":"job"}]});
    assert!(!state.yield_arranged(&json!({}), &mut patch));
    for run in [
        json!({"result_schema":{}}),
        json!({"delivery_contract":{"target":"destination"}}),
    ] {
        assert!(!state.yield_arranged(&run, &mut json!({})));
    }
    assert!(
        !MatterState(json!({"next":"someone else's plan"}))
            .yield_arranged(&json!({}), &mut json!({}))
    );
}

#[test]
fn goal_policy_respects_owner_and_host_limits() -> Result<()> {
    let home = tempfile::tempdir()?;
    let app = open_app(home.path(), "http://127.0.0.1:0");
    for (state, expected) in [
        (json!({"status":"active"}), "continue"),
        (json!({"status":"waiting_event"}), "wait"),
        (json!({"status":"active","next":"check later"}), "wait"),
        (json!({"status":"completed"}), "stop"),
        (json!({"status":"paused"}), "stop"),
        (json!({"transferred":true}), "stop"),
    ] {
        let matter = MatterState(state);
        assert_eq!(matter.held(), expected != "continue");
        assert_eq!(
            matter.policy(&app, &json!({}), false)?.unwrap()["decision"],
            expected
        );
        assert_eq!(
            matter.policy(&app, &json!({}), true)?.unwrap()["decision"],
            "stop"
        );
        assert_eq!(
            matter
                .policy(&app, &json!({"status":"cancelled"}), false)?
                .unwrap()["decision"],
            "stop"
        );
    }
    assert!(record_completion(&mut vec![], vec![("id", json!("  "))], true).is_none());
    Ok(())
}
