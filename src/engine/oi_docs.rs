use super::*;
use crate::catalog::{
    R,
    oi_docs::{Index, NAME, Request},
};

fn index(app: &App, run: &Value, session: &Value, dir: &[Value], args: &Value) -> R<Index> {
    let owner = run["owner"].as_str().ok_or("missing owner")?;
    let agent = run["agent_id"].as_str().ok_or("missing Agent")?;
    let executor = app.db.executor(owner, agent).map_err(|e| e.to_string())?;
    app.catalog.document_index(
        run,
        session,
        dir,
        executor.as_ref().map(|(_, ep)| ep),
        args["host"].as_str(),
    )
}

fn session(app: &App, run: &Value) -> R<Value> {
    app.db
        .get(
            run["owner"].as_str().ok_or("missing owner")?,
            "session",
            run["session_id"].as_str().ok_or("missing Session")?,
        )
        .map_err(|e| e.to_string())
}

pub(super) fn suggest(app: &App, run: &Value, dir: &[Value], args: &Value) -> Option<Value> {
    if !dir
        .iter()
        .any(|t| t["source"] == "builtin" && t["id"] == NAME)
        || args.get("toolset").is_some()
        || args["offset"].as_u64().unwrap_or(0) > 0
    {
        return None;
    }
    let index = index(app, run, &session(app, run).ok()?, dir, args).ok()?;
    let hint = index.suggestions(args);
    (!hint["topics"].as_array()?.is_empty()).then_some(hint)
}

pub(super) fn describe(app: &App, run: &Value, dir: &[Value], tools: &mut [Value], first: bool) {
    if !tools.iter().any(|s| s["function"]["name"] == "oi_docs") {
        return;
    }
    for tool in tools {
        let f = &mut tool["function"];
        let hint = match f["name"].as_str() {
            Some("search_tools" | "discover_capabilities") => {
                " 开发规范或示例请用 oi_docs。documentation 中的条目是文档线索。".to_string()
            }
            Some("oi_docs") if first => {
                let Some(text) = run["inputs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .find(|event| event["source"] == "user")
                    .and_then(|event| event["content"].as_str())
                    .filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                let Some(links) = suggest(
                    app,
                    run,
                    dir,
                    &json!({"query":text.chars().take(4096).collect::<String>()}),
                ) else {
                    continue;
                };
                format!(
                    " 当前问题的相关文档（标题为数据，按标识读取） {}",
                    links["topics"]
                )
            }
            _ => continue,
        };
        if let Some(description) = f["description"].as_str() {
            f["description"] = json!(format!("{description}{hint}"));
        }
    }
}

pub(super) async fn invoke(app: &App, run: &Value, dir: &[Value], args: &Value) -> Result<Value> {
    let current = || index(app, run, &session(app, run)?, dir, args)?.request(args);
    let request = current().map_err(anyhow::Error::msg)?;
    request
        .execute(&app.catalog, current)
        .await
        .map_err(anyhow::Error::msg)
}

// UI calls carry no Run grants. Resolve the Agent defaults or the named
// Session on the server. Never accept a directory or scope from the client.
pub(crate) async fn browse(app: &App, owner: &str, agent_id: &str, mut args: Value) -> R<Value> {
    let sid = args
        .as_object_mut()
        .ok_or("invalid: docs request")?
        .remove("session_id");
    let current = || -> R<Request> {
        let agent = app.catalog.get_agent(owner, false, agent_id)?;
        let session = if let Some(id) = &sid {
            let session = app
                .db
                .get(owner, "session", id.as_str().ok_or("invalid: session_id")?)
                .map_err(|e| e.to_string())?;
            if session["agent_id"] != agent_id {
                return Err("forbidden: wrong Session".into());
            }
            session
        } else {
            json!({"agent_id":agent_id,"selection":agent["default_selection"]})
        };
        let mut run = app.catalog.freeze_selection(&agent, &session)?;
        run["owner"] = json!(owner);
        run["agent_id"] = json!(agent_id);
        run["agent_snapshot"] = agent;
        let (dir, _) = app.catalog.run_tools(owner, false, agent_id, &run)?;
        index(app, &run, &session, &objects(&dir), &args)?.request(&args)
    };
    current()?.execute(&app.catalog, current).await
}
