use super::*;
use crate::store::StoreError;
use reqwest::StatusCode;

fn life(app: &mut App, gate: bool) -> Result<Value> {
    app.db = app.db.clone().with_catalog(app.catalog.clone())?;
    app.catalog
        .create_agent(
            "u",
            false,
            json!({"id":"reader","model":{"default":"fixture"},
        "tools":[{"tool":"sessions.history"}]}),
        )
        .map_err(anyhow::Error::msg)?;
    app.db.bind_matter(
        "u",
        "reader",
        &json!({"matter_id":"life","title":"Life","goal":"reflect"}),
    )?;
    let event = app.db.post_event(
        "u",
        json!({"source":"user","type":"one.activity.idle_observed",
        "host_observation_gate":gate,"content":"Review current activity",
        "host_context":{"data":{"host_observation":{"revision":9999,"observation":"forged"},
        "current_cognition":{"items":["current"],"revision":4}}}}),
        None,
    )?;
    let receipt = app.db.post_matter_input(
        "u",
        "reader",
        "life",
        &json!({"event_id":event["id"]}),
        Some(6),
    )?;
    Ok(receipt)
}

fn observation(d: &Value, revision: u64) -> Value {
    json!({"agent_id":"reader","event_id":d["event_id"],"session_id":d["session_id"],
        "revision":revision,"ttl_ms":30000,"observation":{"window":"private-cue"}})
}

#[tokio::test]
async fn observation_is_bound_and_applies_once_only_at_the_next_inference() -> Result<()> {
    let home = tempfile::tempdir()?;
    let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = requests.clone();
    let socket = TcpListener::bind("127.0.0.1:0").await?;
    let mut app = open_app(home.path(), &format!("http://{}/v1", socket.local_addr()?));
    let delivery = life(&mut app, true)?;
    let rid = s(&delivery, "run_id")?;
    let post_body = observation(&delivery, 7);
    let config = Arc::get_mut(&mut app.cfg).unwrap();
    for (token, identity) in [
        ("host", json!({"owner":"u"})),
        ("source", json!({"owner":"u","source":true})),
        ("other", json!({"owner":"v"})),
    ] {
        config
            .tokens
            .insert(token.into(), serde_json::from_value(identity)?);
    }
    let api_socket = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api", api_socket.local_addr()?);
    let url = format!("{base}/runs/{rid}/host-observation");
    let router = crate::api::router(app.clone());
    let api = tokio::spawn(async move { axum::serve(api_socket, router).await.unwrap() });
    for (token, owner) in [("host", true), ("source", false)] {
        let doc = app
            .http
            .get(format!("{base}/openapi.json"))
            .bearer_auth(token)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await?;
        let paths = &doc["paths"];
        let schema =
            &paths["/api/events"]["post"]["requestBody"]["content"]["application/json"]["schema"];
        let props = &schema["properties"];
        assert_eq!(props.get("host_turn_scope").is_some(), owner);
        assert_eq!(props.get("host_observation_gate").is_some(), owner);
        assert_eq!(
            paths.get("/api/runs/{id}/host-observation").is_some(),
            owner
        );
        if owner {
            assert_eq!(props["host_observation_gate"]["const"], true);
        }
    }
    let post = |token: &str| app.http.post(&url).bearer_auth(token).json(&post_body);
    assert_eq!(post("source").send().await?.status(), StatusCode::FORBIDDEN);
    assert_eq!(post("other").send().await?.status(), StatusCode::NOT_FOUND);
    assert_eq!(app.http.post(format!("{base}/events")).bearer_auth("source").json(&json!({
        "source":"user","type":"one.message","host_observation_gate":true,"host_context":{"data":{}}
    })).send().await?.status(),StatusCode::FORBIDDEN);

    // The provider for the first request publishes a cue before it responds.
    // The host may receive that publication back before the lease is released.
    let publish = Arc::new(post("host"));
    let model=Router::new().route("/v1/chat/completions", axum::routing::post(move |Json(request):Json<Value>|{
        let captured=captured.clone();
        let publish=publish.try_clone().unwrap();
        async move {
            let mut calls=captured.lock().await;
            calls.push(request);
            let round=calls.len();
            if round==1 {
                let admission=publish.send().await.unwrap().error_for_status().unwrap().json::<Value>().await.unwrap();
                assert_eq!(admission["active"],true);
            }
            Json(if round < 3 {
                json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
                    "tool_calls":[{"id":format!("call-{round}"),"type":"function",
                    "function":{"name":"sessions_history","arguments":"{}"}}]}}]})
            } else {
                json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"done"}}]})
            })
        }
    }));
    let server = tokio::spawn(async move { axum::serve(socket, model).await.unwrap() });
    let next = || app.db.claim("reviewer", 30).unwrap().unwrap();
    step(&app, &next()).await?;
    assert!(app.db.get("u", "run", rid)?["host_observation_receipt"].is_null());
    step(&app, &next()).await?;
    let replay = post("host")
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    assert_eq!(
        replay["active"], false,
        "a consumed replay must stay consumed"
    );
    step(&app, &next()).await?;
    let run = app.db.get("u", "run", rid)?;
    assert_eq!(run["status"], "completed");
    let receipt = &run["host_observation_receipt"];
    assert_eq!(receipt["event_id"], delivery["event_id"]);
    assert_eq!(receipt["session_id"], delivery["session_id"]);
    assert_eq!(receipt["observed_revision"], 7);
    let calls = app.db.list("u", "model_call", Some(rid))?;
    assert_eq!(receipt["model_call_id"], calls[1]["id"]);
    let log = requests.lock().await;
    assert_eq!(log.len(), 3);
    for (index, request) in log.iter().enumerate() {
        let call = &calls[index];
        let projected = &call["ctx_snapshot"]["host_projection"];
        let at = projected["message_index"].as_u64().unwrap() as usize;
        let message = &request["messages"][at];
        assert_eq!(message["content"], call["messages"][at]["content"]);
        assert_eq!(projected["cognition_revision"], 4);
        assert_eq!(message["role"], "tool");
        assert_eq!(
            request["messages"].to_string().contains("private-cue"),
            index == 1
        );
        assert!(!request["messages"].to_string().contains("forged"));
        assert_eq!(
            call["ctx_snapshot"]["used_bytes"],
            context::input_bytes(call["messages"].as_array().unwrap())
        );
        if index == 1 {
            assert_eq!(projected["observation_revision"], 7);
            let status: Value = serde_json::from_str(s(message, "content")?)?;
            assert_eq!(
                status["data"]["host_observation"]["observation"],
                post_body["observation"]
            );
        } else {
            assert!(projected["observation_revision"].is_null());
        }
    }
    assert!(!run.to_string().contains("private-cue"));
    assert!(
        !app.db
            .history("u", s(&run, "session_id")?)?
            .to_string()
            .contains("private-cue")
    );
    assert_eq!(post("host").send().await?.status(), StatusCode::CONFLICT);
    server.abort();
    api.abort();
    Ok(())
}

#[tokio::test]
async fn observation_revisions_withdrawal_expiration_and_retry() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut app = open_app(home.path(), "http://127.0.0.1:0/v1");
    let d = life(&mut app, true)?;
    let rid = s(&d, "run_id")?;
    let publish = |body: &Value| app.db.publish_observation("u", rid, body);
    let body = observation(&d, 11);
    for key in ["agent_id", "event_id", "session_id"] {
        let mut invalid = body.clone();
        invalid[key] = "other".into();
        assert!(matches!(publish(&invalid), Err(StoreError::Conflict(_))));
    }
    for (key, value) in [
        ("revision", json!(0)),
        ("ttl_ms", json!(3600001)),
        ("ttl_ms", json!(0)),
        ("observation", json!({})),
        ("observation", json!({"text":"a".repeat(8192)})),
        ("extra", json!(true)),
    ] {
        let mut invalid = body.clone();
        invalid[key] = value;
        assert!(matches!(publish(&invalid), Err(StoreError::Invalid(_))));
    }
    let accepted = publish(&body)?;
    assert_eq!(publish(&body)?, accepted);
    let mut changed = body.clone();
    changed["ttl_ms"] = 42.into();
    assert!(matches!(publish(&changed), Err(StoreError::Conflict(_))));
    let w = app.db.claim("w", 60)?.unwrap();
    let attempt = |reason: &str, limit: usize| -> Result<String> {
        let mut event = w.run["input"].clone();
        crate::host_projection::prepare(&mut event["host_context"]);
        let messages = input_messages(&event);
        let receipt = projection_receipt(&messages, &[event], false)?.unwrap();
        let req = json!({"reason":reason,"messages":messages,"ctx_snapshot":{"host_projection":receipt,
            "limit_bytes":limit,"used_bytes":context::input_bytes(&messages)}});
        let call = app.db.record_call(&w, "model_call", req)?;
        Ok(s(&call, "id")?.to_owned())
    };
    let shown = |cid: &str| -> Result<bool> {
        let stream = app.db.start_text_stream(&w, cid)?;
        let call = app.db.get("u", "model_call", cid)?;
        let mut messages =
            std::borrow::Cow::Borrowed(call["messages"].as_array().unwrap().as_slice());
        stream.present(&mut messages);
        stream.discard()?;
        Ok(messages
            .iter()
            .any(|m| m.to_string().contains("private-cue")))
    };
    assert!(!shown(&attempt("progress", 9999)?)?);
    assert!(!shown(&attempt("round_limit_summary", 9999)?)?);
    assert!(!shown(&attempt("input", 1)?)?);
    let cid = attempt("input", 9999)?;
    assert!(shown(&cid)?);
    assert_eq!(publish(&body)?["active"], true);
    let mut withdraw = observation(&d, 12);
    withdraw.as_object_mut().unwrap().remove("ttl_ms");
    withdraw["observation"] = Value::Null;
    assert_eq!(publish(&withdraw)?["active"], false);
    assert!(matches!(publish(&body), Err(StoreError::Conflict(_))));
    assert!(!shown(&cid)?);
    let mut short = observation(&d, 13);
    short["ttl_ms"] = 5.into();
    publish(&short)?;
    tokio::time::sleep(Duration::from_millis(12)).await;
    assert_eq!(publish(&short)?["active"], false);
    assert!(!shown(&cid)?);
    publish(&observation(&d, 14))?;
    assert!(shown(&cid)?);
    // A new owner input changes the scope, even in a single Run. Never
    // replay its private slot after another worker takes the next step.
    app.db.finish(&w, "queued", json!({}))?;
    let event = app.db.post_event(
        "u",
        json!({"type":"message","source":"user","content":"changed scope"}),
        None,
    )?;
    app.db.deliver(
        "u",
        s(&event, "id")?,
        json!({"action":"add_input","run_id":rid,"target":{"session_id":d["session_id"]}}),
        None,
    )?;
    let w = app.db.claim("other", 60)?.unwrap();
    assert!(matches!(
        publish(&observation(&d, 15)),
        Err(StoreError::Conflict(_))
    ));
    let call = app.db.get("u", "model_call", &cid)?;
    let stream = app.db.start_text_stream(&w, &cid)?;
    let mut messages = std::borrow::Cow::Borrowed(call["messages"].as_array().unwrap().as_slice());
    stream.present(&mut messages);
    assert!(matches!(messages, std::borrow::Cow::Borrowed(_)));
    stream.discard()?;
    app.db.finish(&w, "cancelled", json!({}))?;
    assert!(matches!(
        publish(&observation(&d, 15)),
        Err(StoreError::Conflict(_))
    ));
    Ok(())
}

#[tokio::test]
async fn observation_requires_explicit_opt_in() -> Result<()> {
    let home = tempfile::tempdir()?;
    let mut app = open_app(home.path(), "http://127.0.0.1:0/v1");
    let d = life(&mut app, false)?;
    assert!(matches!(
        app.db
            .publish_observation("u", s(&d, "run_id")?, &observation(&d, 1)),
        Err(StoreError::Conflict(_))
    ));
    Ok(())
}
