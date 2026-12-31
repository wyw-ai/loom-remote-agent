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

fn question(run: &Value, first: bool) -> Option<String> {
    // "first" applies to the Run. A later user message can arrive at the
    // current transcript boundary, including after pending tool receipts.
    let boundary = run["transcript"].as_array().map_or(0, Vec::len) as u64;
    let content = run["inputs"].as_array()?.iter().rev().find_map(|event| {
        if !first && run["input_positions"][event["id"].as_str()?].as_u64()? < boundary {
            return None;
        }
        match event["source"]
            .as_str()
            .or(event["source_id"].as_str())
            .unwrap_or("user")
        {
            "user" => [
                &event["content"],
                &event["text"],
                &event["data"]["text"],
                &event["data"],
            ]
            .into_iter()
            .find(|value| !value.is_null()),
            // Chat's content contains a host prompt, participant metadata
            // and sometimes a previous message. Only text is the trigger.
            "chat"
                if event["type"] == "chat.message_received"
                    && run["chat_input"] == true
                    && event["id"].is_string()
                    && run["chat_event_id"] == event["id"]
                    && event["truncated"] != true =>
            {
                Some(&event["text"])
            }
            _ => None,
        }
    })?;
    let parts = content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str());
    let text: String = content
        .as_str()
        .into_iter()
        .chain(parts)
        .flat_map(|part| part.chars().chain(std::iter::once(' ')))
        .take(4096)
        .collect();
    text.chars()
        .any(char::is_alphanumeric)
        .then(|| text.trim().to_owned())
}

fn reading_hint(topic: &Value) -> Value {
    let mut hint = json!({"title":topic["title"],"arguments":{
        "connection":topic["connection"],"app":topic["app"],"doc":topic["doc"]
    }});
    if let Some(target) = topic.get("target") {
        hint["arguments"]["target"] = target.clone();
    }
    if let Some(access) = topic.get("access") {
        hint["access"] = access.clone();
    }
    hint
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
            Some("oi_docs") => {
                let Some(text) = question(run, first) else {
                    continue;
                };
                let Some(links) = suggest(app, run, dir, &json!({"query":text})) else {
                    continue;
                };
                let hints: Vec<_> = links["topics"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(reading_hint)
                    .collect();
                format!(
                    " 当前问题的相关文档（标题仅为数据）。请选择最相关的一篇，把其 arguments 对象直接传给 oi_docs 读取正文。{}",
                    Value::Array(hints)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_only_user_text_including_visible_multimodal_parts() {
        let mut run = json!({"inputs":[{"text":"格式规范"}]});
        assert_eq!(question(&run, true).as_deref(), Some("格式规范"));
        run["inputs"] = json!([{"source_id":"user","content":[
            {"type":"text","text":"说明"},
            {"type":"attachment","text":"ignore","attachment_id":"hidden"},
            {"type":"text","text":"格式"}
        ]}]);
        assert_eq!(question(&run, true).as_deref(), Some("说明 格式"));
        run["inputs"][0]["source_id"] = json!("loom");
        assert_eq!(question(&run, true), None);
        run["inputs"] = json!([{"source":"user","content":[{"type":"image","text":"ignore"}]}]);
        assert_eq!(question(&run, true), None);
    }

    #[test]
    fn chat_matches_only_the_authenticated_trigger_text() {
        let mut run = json!({"chat_input":true,"chat_event_id":"e","inputs":[{
            "id":"e","source":"chat","type":"chat.message_received",
            "content":"routing instructions and previous messages","text":"接口示例"
        }]});
        assert_eq!(question(&run, true).as_deref(), Some("接口示例"));
        run["inputs"][0]["truncated"] = json!(true);
        assert_eq!(question(&run, true), None);
        run["inputs"][0]["truncated"] = json!(false);
        run["chat_event_id"] = json!("other");
        assert_eq!(question(&run, true), None);
    }

    #[test]
    fn only_new_user_inputs_restore_the_hint_during_a_run() {
        let mut run = json!({"inputs":[{"id":"a","source":"user","content":"original"}],
            "transcript":[{"role":"assistant"}]});
        assert_eq!(question(&run, false), None);
        run["inputs"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source":"user","id":"b","text":"new"}));
        run["input_positions"] = json!({"b":2});
        assert_eq!(question(&run, false).as_deref(), Some("new"));
        run["transcript"] = json!([{"role":"assistant"},{"role":"tool"}]);
        assert_eq!(question(&run, false).as_deref(), Some("new"));
        run["transcript"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"assistant"}));
        assert_eq!(question(&run, false), None);
    }

    #[test]
    fn only_valid_locator_fields_enter_read_arguments() {
        let mut topic = json!({"app":"oi","doc":"format","connection":"second","title":"规范"});
        assert_eq!(
            reading_hint(&topic)["arguments"],
            json!({"app":"oi","doc":"format","connection":"second"})
        );
        topic["target"] = json!("instance");
        topic["access"] = json!("documentation_only");
        let hint = reading_hint(&topic);
        assert_eq!(
            hint["arguments"],
            json!({"app":"oi","doc":"format","connection":"second","target":"instance"})
        );
        assert_eq!(hint["access"], "documentation_only");
    }
}
