use super::*;

fn fixture() -> (tempfile::TempDir, App) {
    let home = tempfile::tempdir().unwrap();
    let mut app = crate::engine::recovery_tests::open_app(home.path(), "http://127.0.0.1:0");
    app.catalog = app
        .catalog
        .with_models(std::iter::once("fixture".to_owned()));
    app.db = app.db.with_catalog(app.catalog.clone()).unwrap();
    app.catalog
        .create_agent(
            "u",
            false,
            json!({"id":"worker","model":"fixture","work_mode":"matter"}),
        )
        .unwrap();
    (home, app)
}

async fn execute(app: &App, w: &Work, action: &str, args: Value) -> Result<Value> {
    let (dir, _) = catalog(app.catalog.run_tools("u", false, "worker", &w.run))?;
    let call = app.db.record_call(w,"tool_call",json!({
        "tool_id":format!("remote_agent.{action}"),"entry":"direct","directory":dir,"arguments":args
    }))?;
    let output = crate::engine::tools::resume(app, w, &call).await?;
    let saved = app.db.get("u", "tool_call", s(&call, "id")?)?;
    if saved["status"] == "failed" {
        bail!("{}", saved["error"]);
    }
    assert_eq!(saved["status"], "completed", "{saved}");
    assert_eq!(output, crate::engine::tools::resume(app, w, &saved).await?);
    Ok(output)
}

#[tokio::test]
async fn ordinary_matter_tools_claim_forward_track_and_keep_private_sessions_out() -> Result<()> {
    let (_home, app) = fixture();
    let outside = app
        .db
        .create_session("u", json!({"agent_id":"worker","title":"private title"}))?;
    let first = app.db.post_work(
        "u",
        "worker",
        &json!({"content":"work on report"}),
        "one",
        None,
    )?;
    let w = app.db.claim("fixture", 60)?.unwrap();
    let idle = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"get","matter_id":first["matter_id"]}),
    )
    .await?;
    assert_eq!(idle["reception"], true);
    let ingress = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"agent","view":"ingress","target":"self"}),
    )
    .await?;
    assert_eq!(ingress["can_bind_here"], false);
    let guide = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"agent","view":"docs","query":"事件订阅"}),
    )
    .await?;
    assert!(guide["items"].to_string().contains("watch_event"));
    let started = execute(&app,&w,"dispatch",json!({"operation":"start_matter","title":"Report","goal":"private details","evidence_refs":[]})).await?;
    assert_eq!(started["matter_id"], first["matter_id"]);
    assert!(started.get("session_id").is_none());
    let ingress = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"agent","view":"ingress","target":"self"}),
    )
    .await?;
    assert_eq!(ingress["can_bind_here"], true);
    let watches = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"watches"}),
    )
    .await?;
    assert_eq!(watches["items"], json!([]));
    let usage = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"usage"}),
    )
    .await?;
    assert_eq!(usage["matter_id"], started["matter_id"]);
    assert!(usage.get("runs").is_none() && usage.get("tokens").is_some());
    assert!(
        execute(
            &app,
            &w,
            "inspect",
            json!({"resource":"matter","view":"usage","matter_id":"another"})
        )
        .await
        .is_err()
    );
    let status = execute(
        &app,
        &w,
        "control",
        json!({"operation":"set_matter_status","status":"waiting_user"}),
    )
    .await?;
    assert_eq!(status["status"], "waiting_user");
    let stale = json!({"operation":"set_matter_status","status":"completed","matter_id":started["matter_id"],"expected_revision":started["revision"]});
    assert!(execute(&app, &w, "control", stale).await.is_err());
    let here = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"get"}),
    )
    .await?;
    assert_eq!(here["goal"], "private details");
    let update = json!({"operation":"set_matter_model","model":"fixture","matter_id":here["matter_id"],"expected_revision":here["revision"]});
    let route = execute(&app, &w, "control", update).await?;
    assert_eq!(route["effective"], "next_run");
    app.db
        .finish(&w, "completed", json!({"output":"question"}))?;

    let follow = app
        .db
        .post_work("u", "worker", &json!({"content":"yes"}), "two", None)?;
    let w = app.db.claim("fixture", 60)?.unwrap();
    let visible = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"list"}),
    )
    .await?;
    assert_eq!(visible["items"][0]["matter_id"], here["matter_id"]);
    assert!(!visible.to_string().contains("private"));
    let sessions = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"session","view":"list"}),
    )
    .await?;
    assert!(!sessions.to_string().contains("private title"));
    assert!(
        execute(
            &app,
            &w,
            "inspect",
            json!({"resource":"session","target":outside["id"]})
        )
        .await
        .is_err()
    );
    let found = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"get","matter_id":here["matter_id"]}),
    )
    .await?;
    assert!(found.get("goal").is_none());
    let forwarded = execute(&app,&w,"dispatch",json!({"operation":"forward_to_matter","instruction":"confirmed","matter_id":here["matter_id"]})).await?;
    assert_eq!(forwarded["event_id"], follow["event_id"]);
    let tracked = execute(
        &app,
        &w,
        "track",
        json!({"matter_id":here["matter_id"],"event_id":follow["event_id"]}),
    )
    .await?;
    assert_eq!(tracked["state"], "accepted");
    assert!(tracked.get("session_id").is_none() && tracked.get("source_session_id").is_none());
    Ok(())
}

#[tokio::test]
async fn ordinary_matter_inbox_pulls_at_boundary_and_respects_active_mode() -> Result<()> {
    let (_home, app) = fixture();
    app.db.bind_matter(
        "u",
        "worker",
        &json!({"matter_id":"project","title":"Project","goal":"Read"}),
    )?;
    for value in ["first", "next"] {
        let e = app.db.post_event(
            "u",
            json!({"source":"user","type":"message","content":value}),
            None,
        )?;
        app.db
            .post_matter_input("u", "worker", "project", &json!({"event_id":e["id"]}), None)?;
    }
    let w = app.db.claim("fixture", 60)?.unwrap();
    let inbox = execute(
        &app,
        &w,
        "inspect",
        json!({"resource":"matter","view":"inbox"}),
    )
    .await?;
    assert_eq!(inbox["total"], 1);
    let seq = &inbox["items"][0]["seq"];
    catalog(
        app.catalog
            .patch_agent("u", true, "worker", json!({"work_mode":"session"})),
    )?;
    let pull = execute(
        &app,
        &w,
        "control",
        json!({"operation":"pull_messages","snapshot":inbox["snapshot"],"seqs":[seq]}),
    )
    .await?;
    assert_eq!(pull["accepted"], json!([seq]));
    let (fresh, _) =
        app.db
            .inbox_boundary(&w, 2, Some(crate::store::matter::InboxNotice::Inspect))?;
    assert_eq!(fresh["inputs"][1]["content"], "next");
    Ok(())
}
