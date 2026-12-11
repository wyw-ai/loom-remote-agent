use super::*;
use crate::catalog::ToolScope;
use crate::context::NoteReadOptions;
use mlua::{HookTriggers, Lua, LuaSerdeExt, Table, VmState};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub fn wire_name(id: &str) -> String {
    // Preserve ordinary function names. Escape dots and underscores separately to avoid collisions.
    id.replace('_', "_u").replace('.', "_d").replace('-', "_h")
}
pub(crate) fn model_name(tool: &Value, id: &str) -> String {
    if tool["source"] == "oi" {
        let name = tool["model_name"].as_str().unwrap_or(id);
        // Existing catalogs may predate the host control marker.
        if name != "session_control" {
            return name.to_string();
        }
    }
    wire_name(id)
}

fn native_tool_id<'a>(dir: &'a [Value], name: &str) -> Option<&'a str> {
    dir.iter()
        .filter(|tool| tool["direct"] == true)
        .find_map(|tool| {
            let id = tool["id"].as_str()?;
            (model_name(tool, id) == name).then_some(id)
        })
}

fn program_tool_id<'a>(dir: &'a [Value], name: &str) -> Option<&'a str> {
    dir.iter()
        .find_map(|tool| tool["id"].as_str().filter(|id| *id == name))
        .or_else(|| {
            dir.iter()
                .filter(|tool| tool["direct"] == true || tool["source"] == "oi")
                .find_map(|tool| {
                    let id = tool["id"].as_str()?;
                    (model_name(tool, id) == name).then_some(id)
                })
        })
}

fn result_of(call: &Value) -> Value {
    if call["status"] == "failed" {
        json!({"error":call["error"].as_str().unwrap_or("tool failed")})
    } else {
        call["result"].clone()
    }
}
fn done(v: &Value) -> bool {
    matches!(
        v["status"].as_str(),
        Some("completed" | "failed" | "cancelled")
    )
}
fn pending(id: &str) -> Value {
    json!({"waiting_for":[id]})
}

fn inject_workspace_session(
    service: Option<&str>,
    tool: &Value,
    session_id: &str,
    args: &mut Value,
) -> Result<()> {
    let Some(service) = service else {
        return Ok(());
    };
    if tool["source"] != "oi"
        || tool["binding"]["service"].as_str() != Some(service)
        || tool
            .pointer("/input_schema/properties/session_id")
            .is_none()
    {
        return Ok(());
    }
    let arguments = args
        .as_object_mut()
        .context("workspace tool arguments must be an object")?;
    arguments.insert("session_id".into(), json!(session_id));
    Ok(())
}

async fn referenced_note(
    app: &App,
    owner: &str,
    sid: &str,
    reference: &str,
    options: NoteReadOptions,
) -> Result<Value> {
    let mut parts = reference.split(':');
    let source = parts
        .next()
        .filter(|s| *s == "note")
        .and_then(|_| parts.next())
        .context("invalid Note reference")?;
    if source != sid {
        let history = app.db.history(owner, sid)?;
        let mut inherited = false;
        for item in objects(&history) {
            if item["role"] != "tool" {
                continue;
            }
            let content = &item["content"];
            let carries = content["note_ref"] == reference
                || content["content"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|p| p["note_ref"] == reference));
            if carries
                && let Some(id) = item["tool_call_id"].as_str()
                && app.db.get(owner, "tool_call", id)?["session_id"] == source
            {
                inherited = true;
                break;
            }
        }
        if !inherited {
            bail!("Note is outside this Session")
        }
    }
    let notes = app.notes.clone();
    let source = source.to_owned();
    let reference = reference.to_owned();
    let budget = app.cfg.note_budget;
    // A literal search can scan the whole file even when it returns a single short snippet.
    Ok(
        tokio::task::spawn_blocking(move || notes.read_tool(&source, &reference, &options, budget))
            .await??,
    )
}

pub async fn top(
    app: &App,
    w: &Work,
    dir: &[Value],
    name: &str,
    args: Value,
    key: &str,
) -> Result<(String, Value)> {
    let (id, kind) = match name {
        "search_tools" if discovery::available(dir) => ("search_tools", "discovery"),
        "code_exec" => ("code_exec", "code"),
        _ => (native_tool_id(dir, name).unwrap_or(""), "direct"),
    };
    let entry = app.db.record_call(
        w,
        "tool_call",
        json!({"call_key":key,"tool_id":id,"arguments":args,"entry":kind,"directory":dir}),
    )?;
    let cid = s(&entry, "id")?.to_owned();
    let output = if done(&entry) {
        result_of(&entry)
    } else if entry["_created"] != true {
        resume(app, w, &entry).await?
    } else if kind == "discovery" {
        search(app, w, dir, &entry)?
    } else if id == "code_exec" {
        let v = match args["code"].as_str() {
            Some(code) => code_exec(app, w, dir, &cid, code).await,
            None => Err(anyhow!("code_exec requires Lua code")),
        };
        settle(app, w, &entry, v)?
    } else if id.is_empty() {
        settle(app, w, &entry, Err(anyhow!("unavailable native tool")))?
    } else {
        invoke(app, w, dir, &entry).await?
    };
    Ok((cid, output))
}
fn search(app: &App, w: &Work, directory: &[Value], call: &Value) -> Result<Value> {
    let value = app
        .catalog
        .tools_for_workspace(
            s(&w.run, "owner")?,
            false,
            s(&w.run, "agent_id")?,
            &w.run["workspace"],
        )
        .map_err(anyhow::Error::msg)
        .and_then(|live| {
            discovery::search(
                directory,
                live.as_array().context("invalid tool directory")?,
                &call["arguments"],
            )
        });
    settle(app, w, call, value)
}
pub async fn resume(app: &App, w: &Work, call: &Value) -> Result<Value> {
    if done(call) {
        return Ok(result_of(call));
    }
    if call["entry"] == "discovery" && call["tool_id"] == "search_tools" {
        return search(app, w, &objects(&call["directory"]), call);
    }
    if call["tool_id"] != "code_exec" {
        return recover_member(app, w, call).await;
    }
    // The outer program was admitted but had not parked or returned a result.
    // Its child ordinals address durable calls, including any dispatch already started.
    if call["status"] == "pending" {
        let directory = objects(&call["directory"]);
        let value = match call["arguments"]["code"].as_str() {
            Some(code) => code_exec(app, w, &directory, s(call, "id")?, code).await,
            None => Err(anyhow!("code_exec requires Lua code")),
        };
        return settle(app, w, call, value);
    }
    let all = app
        .db
        .list(s(&w.run, "owner")?, "tool_call", Some(s(&w.run, "id")?))?;
    let mut children = objects(&all)
        .into_iter()
        .filter(|c| c["parent_id"] == call["id"])
        .collect::<Vec<_>>();
    if children.is_empty() {
        return Ok(pending(s(call, "id")?));
    }
    for child in &mut children {
        if !done(child) {
            recover_member(app, w, child).await?;
            *child = app
                .db
                .get(s(&w.run, "owner")?, "tool_call", s(child, "id")?)?;
        }
    }
    let waits = children
        .iter()
        .filter(|c| !done(c))
        .map(|c| c["id"].clone())
        .collect::<Vec<_>>();
    if !waits.is_empty() {
        return Ok(json!({"waiting_for":waits}));
    }
    let results = children
        .iter()
        .map(|c| json!({"tool_id":c["tool_id"],"call_id":c["id"],"result":result_of(c)}))
        .collect::<Vec<_>>();
    settle(app, w, call, Ok(json!(results)))
}
async fn recover_member(app: &App, w: &Work, call: &Value) -> Result<Value> {
    let cid = s(call, "id")?;
    let dir = objects(&call["directory"]);
    if call["status"] == "approved"
        || (call["status"] == "pending" && call["external_dispatch"].is_null())
    {
        return invoke(app, w, &dir, call).await;
    }
    if call["external_dispatch"].is_object() && call["status"] != "accepted" {
        if !app.db.renew(w, app.cfg.lease_seconds)? {
            return Err(crate::store::StoreError::StaleLease.into());
        }
        let mut args = call["arguments"].clone();
        if let Some(tool) = dir.iter().find(|tool| tool["id"] == call["tool_id"]) {
            inject_workspace_session(
                app.cfg.workspace_service.as_deref(),
                tool,
                s(&w.run, "session_id")?,
                &mut args,
            )?;
        }
        let mut tracking = call["external_dispatch"].clone();
        if let Some(job) = call.get("job_id") {
            tracking["job_id"] = job.clone();
        }
        let result = app
            .catalog
            .recover(
                ToolScope {
                    owner: s(&w.run, "owner")?,
                    agent: s(&w.run, "agent_id")?,
                    directory: &call["directory"],
                },
                s(call, "tool_id")?,
                args,
                &tracking,
            )
            .await;
        match result {
            Ok(v) if v["status"] == "completed" => {
                return settle(app, w, call, Ok(v["result"].clone()));
            }
            Ok(v) if v["status"] == "waiting" => {
                app.db.update_call(
                    w,
                    "tool_call",
                    cid,
                    json!({"status":"accepted","job_id":v["job_id"]}),
                )?;
            }
            _ => {
                app.db.update_call(
                    w,
                    "tool_call",
                    cid,
                    json!({"status":"unknown","recovery_status":"awaiting_verification"}),
                )?;
            }
        }
    }
    Ok(pending(cid))
}
fn settle(app: &App, w: &Work, call: &Value, result: Result<Value>) -> Result<Value> {
    let id = s(call, "id")?;
    match result {
        Ok(v) if v.get("waiting_for").is_some() => {
            app.db.update_call(
                w,
                "tool_call",
                id,
                json!({"status":"waiting","waiting_for":v["waiting_for"]}),
            )?;
            Ok(v)
        }
        Ok(mut v) => {
            let tool = call["tool_id"].as_str().unwrap_or("");
            let mut receipt = json!({"status":"completed"});
            if let Some(def) = call["directory"].as_array().and_then(|entries| {
                entries
                    .iter()
                    .find(|t| t["id"] == tool && t["source"] == "oi")
            }) {
                receipt["oi_call_id"] = v["_meta"]["call_id"].clone();
                receipt["binding"] = def["binding"].clone();
                receipt["binding_revision"] = def["revision"].clone();
                if v["isError"] == true {
                    if def["binding"]["transport"] == "http"
                        && v.pointer("/structuredContent/error/code")
                            == Some(&json!("CALL_RESULT_UNKNOWN"))
                    {
                        receipt["status"] = json!("unknown");
                        receipt["recovery_status"] = json!("awaiting_verification");
                        receipt["result"] = v;
                        app.db.update_call(w, "tool_call", id, receipt)?;
                        return Ok(pending(id));
                    }
                    receipt["status"] = json!("failed");
                    receipt["error"] = json!(format!("OI tool error: {}", v["content"]));
                }
            }
            if !matches!(tool, "read_note" | "code_exec" | "search_notes") {
                v = store_parts(app, call, v)?;
            }
            // Commit the remote correlation, result, and terminal state together.
            receipt["result"] = v;
            let saved = app.db.update_call(w, "tool_call", id, receipt)?;
            Ok(result_of(&saved))
        }
        Err(e) => {
            let msg = e.to_string();
            app.db
                .update_call(w, "tool_call", id, json!({"status":"failed","error":msg}))?;
            Ok(json!({"error":msg}))
        }
    }
}
async fn invoke(app: &App, w: &Work, dir: &[Value], call: &Value) -> Result<Value> {
    let owner = s(&w.run, "owner")?;
    let agent = s(&w.run, "agent_id")?;
    let sid = s(&w.run, "session_id")?;
    let id = s(call, "tool_id")?;
    let outcome:Result<Value>=async {
        let snapshot=json!(dir);
        let tool=app.catalog.authorize(owner,false,agent,id,&snapshot).map_err(anyhow::Error::msg)?;
        let mut effective_args=call["arguments"].clone();
        inject_workspace_session(app.cfg.workspace_service.as_deref(),&tool,sid,&mut effective_args)?;
        let args=&effective_args;
        if let Some(schema)=tool.get("input_schema").filter(|s|s.is_object()){
            let validator=jsonschema::validator_for(schema).map_err(|e|anyhow!("invalid tool schema: {e}"))?;
            if !validator.is_valid(args){bail!("arguments do not match tool schema")}
        }
        if !app.db.renew(w,app.cfg.lease_seconds)?{bail!("run is no longer active")}
        if (tool["requires_approval"]==true||tool["approval"]=="required") && call["status"]!="approved"{
            app.db.update_call(w,"tool_call",s(call,"id")?,json!({"status":"awaiting_approval"}))?;
            return Ok(pending(s(call,"id")?))
        }
        match id{
            "ask_user"=>{
                app.db.update_call(w,"tool_call",s(call,"id")?,json!({"status":"awaiting_input","question":s(args,"question")?}))?;
                Ok(pending(s(call,"id")?))
            }
            "agents.get"=>Ok(app.catalog.get_agent(owner,false,agent).map_err(anyhow::Error::msg)?),
            "sessions.history"=>Ok(app.db.history(owner,sid)?),
            "context.preview"=>super::preview(app,owner,sid,agent),
            "events.search"=>{
                if args["scope"]!="current_agent_inbox"{bail!("unsupported event scope")}
                let deliveries=app.db.list(owner,"delivery",None)?;
                let mut events=vec![];
                for delivery in objects(&deliveries){if delivery["target"]["agent_id"]==agent && delivery["target"]["session_id"].is_null(){events.push(app.db.get(owner,"event",s(&delivery,"event_id")?)?)}}
                Ok(json!(events))
            }
            "write_note"=>Ok(json!(app.notes.write_once(sid,s(call,"id")?,s(args,"description")?,s(args,"body")?)?)),
            "search_notes"=>Ok(json!(app.notes.search(sid,args["keyword"].as_str(),args["cursor"].as_str(),args["limit"].as_u64().unwrap_or(20) as usize)?)),
            "read_note"=>{
                let options: NoteReadOptions = serde_json::from_value(args.clone())?;
                referenced_note(app,owner,sid,s(args,"note_ref")?,options).await
            }
            _=>{
                let mut ctx=json!({"agent_id":agent,"session_id":sid,"run_id":w.run["id"],"tool_call_id":call["id"]});
                if let Some(r)=args["note_ref"].as_str(){
                    app.catalog.authorize(owner,false,agent,"read_note",&snapshot).map_err(anyhow::Error::msg)?;
                    // Existing Lua plugins receive the exact text (within the configured read budget).
                    ctx["note"]=referenced_note(app,owner,sid,r,NoteReadOptions{full:true,..Default::default()}).await?;
                }
                let cid=s(call,"id")?;
                let tracked=tool["effectful"]==true || tool["source"]=="mcp" || matches!(id,"plugins.install"|"plugins.set_enabled"|"settings.update"|"agents.update");
                let mut tracking=json!({"tool_call_id":cid,"idempotency_key":cid,"dispatched_at_ms":chrono::Utc::now().timestamp_millis(),"service":tool["connection_key"],"arguments":args,"recovery":tool["recovery"]});
                if tool["source"] == "oi" {
                    tracking["binding"] = tool["binding"].clone();
                    tracking["binding_revision"] = tool["revision"].clone();
                    tracking["service"] = tool["binding"]["service"].clone();
                }
                if tracked{app.db.begin_external(w,cid,tracking.clone())?;}
                let scope=ToolScope{owner,agent,directory:&snapshot};
                let output=app.catalog.execute_tracked(scope,id,args.clone(),&ctx,&tracking).await;
                let out=match output{
                    Ok(out)=>out,
                    Err(ref error) if tracked && error.starts_with("external outcome unknown:")=>{
                        let existing=app.db.get(owner,"tool_call",cid)?;
                        if done(&existing){return Ok(result_of(&existing))}
                        if !app.db.renew(w,app.cfg.lease_seconds)? {return Err(crate::store::StoreError::StaleLease.into())}
                        let recovered=app.catalog.recover(scope,id,args.clone(),&tracking).await;
                        if let Ok(v)=recovered {
                            if v["status"]=="completed"{return Ok(v["result"].clone())}
                            if v["status"]=="waiting" {app.db.update_call(w,"tool_call",cid,json!({"status":"accepted","job_id":v["job_id"]}))?;return Ok(pending(cid))}
                        }
                        app.db.update_call(w,"tool_call",cid,json!({"status":"unknown","recovery_status":"awaiting_verification"}))?;return Ok(pending(cid))
                    }
                    Err(e)=>return Err(anyhow!(e))
                };
                if tool["source"] == "oi" {
                    return Ok(out);
                }
                let receipt=out.get("structuredContent").unwrap_or(&out);
                if matches!(receipt["status"].as_str(),Some("accepted"|"pending"|"waiting")) || (tracked && !receipt["job_id"].is_null() && receipt["status"]!="completed"){
                    app.db.update_call(w,"tool_call",cid,json!({"status":"accepted","job_id":receipt["job_id"]}))?;
                    return Ok(pending(s(call,"id")?))
                }
                Ok(out)
            }
        }
    }.await;
    if outcome
        .as_ref()
        .ok()
        .is_some_and(|v| v.get("waiting_for").is_some())
    {
        let existing = app.db.get(owner, "tool_call", s(call, "id")?)?;
        if done(&existing) {
            return Ok(result_of(&existing));
        }
        return outcome;
    }
    settle(app, w, call, outcome)
}

#[derive(Clone)]
struct Program {
    app: App,
    work: Work,
    dir: Vec<Value>,
    parent: String,
    ordinal: Arc<AtomicUsize>,
}
impl Program {
    async fn call(&self, name: String, args: Value) -> Result<Value> {
        let n = self.ordinal.fetch_add(1, Ordering::Relaxed);
        if n >= 64 {
            bail!("program tool-call limit exceeded")
        }
        let id = program_tool_id(&self.dir, &name);
        let entry=self.app.db.record_call(&self.work,"tool_call",json!({"call_key":format!("{}:{n}",self.parent),"parent_id":self.parent,"tool_id":id.unwrap_or(&name),"arguments":args,"entry":"program","directory":self.dir}))?;
        if done(&entry) {
            return Ok(result_of(&entry));
        }
        if id.is_none() {
            return settle(
                &self.app,
                &self.work,
                &entry,
                Err(anyhow!("not available through Code Mode")),
            );
        }
        if entry["_created"] != true {
            return recover_member(&self.app, &self.work, &entry).await;
        }
        invoke(&self.app, &self.work, &self.dir, &entry).await
    }
}
async fn code_exec(app: &App, w: &Work, dir: &[Value], parent: &str, code: &str) -> Result<Value> {
    if code.len() > 65536 {
        bail!("program too large")
    }
    let lua = Lua::new();
    lua.set_memory_limit(8 * 1024 * 1024)?;
    let ticks = AtomicUsize::new(0);
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(1000),
        move |_, _| {
            if ticks.fetch_add(1, Ordering::Relaxed) > 1000 {
                return Err(mlua::Error::runtime("Lua instruction budget exhausted"));
            }
            Ok(VmState::Continue)
        },
    )?;
    let env = lua.create_table()?;
    let globals = lua.globals();
    for name in [
        "ipairs", "pairs", "next", "select", "tonumber", "tostring", "type", "assert", "error",
        "math", "table", "string", "utf8",
    ] {
        env.set(name, globals.get::<mlua::Value>(name)?)?;
    }
    let program = Program {
        app: app.clone(),
        work: w.clone(),
        dir: dir.to_vec(),
        parent: parent.into(),
        ordinal: Default::default(),
    };
    let api = lua.create_table()?;
    let one = program.clone();
    api.set(
        "call",
        lua.create_async_function(move |lua, (id, params): (String, Option<Table>)| {
            let pr = one.clone();
            async move {
                let args = params
                    .map(|t| lua.from_value::<Value>(mlua::Value::Table(t)))
                    .transpose()?
                    .unwrap_or(json!({}));
                let out = pr.call(id, args).await.map_err(mlua::Error::external)?;
                lua.to_value(&out)
            }
        })?,
    )?;
    api.set(
        "parallel",
        lua.create_async_function(move |lua, list: Table| {
            let pr = program.clone();
            async move {
                let mut jobs = Vec::new();
                for it in list.sequence_values::<Table>() {
                    let item = it?;
                    let id = item.get::<String>("id")?;
                    let args = item
                        .get::<Option<Table>>("args")?
                        .map(|t| lua.from_value::<Value>(mlua::Value::Table(t)))
                        .transpose()?
                        .unwrap_or(json!({}));
                    jobs.push(pr.call(id, args));
                }
                let out = futures_util::future::try_join_all(jobs)
                    .await
                    .map_err(mlua::Error::external)?;
                lua.to_value(&out)
            }
        })?,
    )?;
    env.set("tools", api)?;
    env.set("wait_for", lua.create_function(|_, v: mlua::Value| Ok(v))?)?;
    let value: mlua::Value = lua
        .load(code)
        .set_mode(mlua::ChunkMode::Text)
        .set_environment(env)
        .eval_async()
        .await?;
    let all = app
        .db
        .list(s(&w.run, "owner")?, "tool_call", Some(s(&w.run, "id")?))?;
    let waits = objects(&all)
        .into_iter()
        .filter(|c| c["parent_id"] == parent && !done(c))
        .map(|c| c["id"].clone())
        .collect::<Vec<_>>();
    if !waits.is_empty() {
        return Ok(json!({"waiting_for":waits}));
    }
    Ok(lua.from_value(value)?)
}

#[cfg(test)]
mod alias_tests {
    use super::*;

    #[test]
    fn legacy_workspace_session_is_trusted_only_for_the_declared_oi_contract() {
        let mut tool = json!({"source":"oi","binding":{"service":"workspace","workspace":{"workspace_ref":"project-a"}},
            "input_schema":{"properties":{"session_id":{"type":"string"}}}});
        let mut args = json!({"path":"README.md"});
        inject_workspace_session(Some("workspace"), &tool, "current", &mut args).unwrap();
        assert_eq!(args, json!({"session_id":"current","path":"README.md"}));
        for (service, source, declared, expected) in [
            (Some("workspace"), "oi", true, "current"),
            (Some("workspace"), "oi", false, "caller"),
            (Some("another"), "oi", true, "caller"),
            (None, "oi", true, "caller"),
            (Some("workspace"), "mcp", true, "caller"),
        ] {
            tool["source"] = json!(source);
            tool["input_schema"]["properties"] = if declared {
                json!({"session_id":{"type":"string"}})
            } else {
                json!({})
            };
            let mut args = json!({"session_id":"caller"});
            inject_workspace_session(service, &tool, "current", &mut args).unwrap();
            assert_eq!(args["session_id"], expected);
        }
    }

    #[test]
    fn deferred_alias_is_callable_only_from_programs() {
        let dir = [
            json!({"id":"office.work.read_file","source":"oi","model_name":"mac_read_file","direct":true}),
            json!({"id":"office.docs.lookup","source":"oi","model_name":"documents_lookup","direct":false}),
        ];
        assert_eq!(
            native_tool_id(&dir, "mac_read_file"),
            Some("office.work.read_file")
        );
        assert_eq!(native_tool_id(&dir, "documents_lookup"), None);
        assert_eq!(
            program_tool_id(&dir, "documents_lookup"),
            Some("office.docs.lookup")
        );
        assert_eq!(
            program_tool_id(&dir, "office.docs.lookup"),
            Some("office.docs.lookup")
        );
        assert_eq!(
            program_tool_id(&dir, "mac_read_file"),
            Some("office.work.read_file")
        );
        assert_eq!(program_tool_id(&dir, "another_service_lookup"), None);
    }
}
