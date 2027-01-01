use super::*;
use sha2::{Digest, Sha256};

pub(crate) const NAMES: &[&str] = &[
    "context.fork",
    "context.join",
    "start_matter",
    "forward_to_matter",
    "set_matter_model",
    "inbox_status",
    "pull_messages",
];

pub(crate) fn descriptor(name: &str) -> Value {
    if matches!(name, "context.fork" | "context.join") {
        return forks::descriptor(name);
    }
    let refs = json!({"type":"array","maxItems":32,"items":{"type":"string"},"description":"IDs of supporting Events visible in the source Session. Use [] if none."});
    let retain = json!({"type":"boolean","description":"Coordinate the response here instead of asking the first receiving Matter to coordinate. Explain who will contact whom in the handoff. This does not send a message or change tool access."});
    let event = json!({"type":"string","minLength":1});
    let (description, fields, required) = match name {
        "start_matter" => (
            "Claim this Session for an ongoing Matter, or open a separate Session for part of an actual input. For separate use an input event_id and put only that recipient's instructions in goal.",
            json!({"title":{"type":"string","minLength":1,"maxLength":256},"goal":{"type":"string","minLength":1,"maxLength":16384},
                "completion_condition":{"type":"string","minLength":1,"maxLength":2048,"description":"For a deliverable, its verifiable finish condition. Retained with the Goal across Runs."},
                "retain_reply":retain,"placement":{"type":"string","enum":["current","separate"]},"event_id":event,"evidence_refs":refs,
                "initial_model":{"type":"object","properties":{"model":{"type":"string"},"fallbacks":{"type":"array","items":{"type":"string"}}},"required":["model"],"additionalProperties":false}}),
            json!(["title", "goal", "evidence_refs"]),
        ),
        "forward_to_matter" => (
            "Transfer an input to an existing Matter of this Agent. Only instruction is delivered. Omit attention to queue silently, use {} to flag or add a note up to 15 graphemes.",
            json!({"matter_id":event,"event_id":event,"instruction":{"type":"string","minLength":1,"maxLength":16384},"evidence_refs":refs,"retain_reply":retain,"continue_exchange":{"type":"boolean","description":"Assign follow-ups of this Chat exchange to that same Matter. Default transfers one input only."},
            "attention":{"type":"object","properties":{"note":{"type":"string"}},"additionalProperties":false}}),
            json!(["matter_id", "event_id", "instruction"]),
        ),
        "set_matter_model" => (
            "Set a permitted route and optional ordered fallbacks only for this Agent's Matter, effective next Run. Send model=null to inherit again. Use the current Matter revision.",
            json!({"matter_id":event,"model":{"type":["string","null"],"minLength":1},"fallbacks":{"type":"array","uniqueItems":true,"items":event},"expected_revision":{"type":"integer","minimum":1}}),
            json!(["matter_id", "model", "expected_revision"]),
        ),
        _ => (
            if name == "inbox_status" {
                "Check pending Inbox metadata for this Session. Filter, select sequence numbers or reuse a snapshot. Does not consume messages."
            } else {
                "Claim pending messages. The selected inputs arrive after all tool results. Use the last snapshot or supply an explicit one."
            },
            json!({"filter":{"type":"string","enum":["all","marked"]},"snapshot":event,"limit":{"type":"integer","minimum":1},
                "seqs":{"type":"array","maxItems":256,"items":{"type":"integer","minimum":1}}}),
            json!([]),
        ),
    };
    json!({"id":name,"source":"builtin","direct":matches!(name,"start_matter"|"forward_to_matter"|"set_matter_model"),"requires_approval":false,
        "revision":"1","description":description,"input_schema":{"type":"object","properties":fields,"required":required,"additionalProperties":false}})
}
fn snapshot(m: &Value, owner: &str, position: i64) -> String {
    let key = json!([
        owner,
        m["agent_id"],
        m["matter_id"],
        m["session_id"],
        m["revision"],
        position
    ]);
    format!("{position}.{:x}", Sha256::digest(key.to_string()))
}
fn inspect(c: &Connection, m: &Value, run: &mut Value, args: &Value, pull: bool) -> Result<Value> {
    if pull && (delivery::single_input(run) || run["input"]["type"] == "context.joined") {
        return Err(conflict("this Run cannot pull additional inputs"));
    }
    let owner = field(run, "owner")?;
    let agent = field(run, "agent_id")?;
    let mid = field(m, "matter_id")?;
    let now: i64 = c.query_row(
        "SELECT position_id FROM matters WHERE owner=? AND agent=? AND mid=?",
        [owner, agent, mid],
        |r| r.get(0),
    )?;
    let saved = args["snapshot"].as_str().or_else(|| {
        if pull {
            run["inbox_snapshot"].as_str()
        } else {
            None
        }
    });
    let position = match saved {
        Some(s) => s
            .split_once('.')
            .and_then(|(i, _)| i.parse::<i64>().ok())
            .filter(|&i| i >= 0 && i <= now && snapshot(m, owner, i) == s)
            .ok_or_else(|| conflict("Inbox snapshot is stale or belongs to another Session"))?,
        None => now,
    };
    let token = snapshot(m, owner, position);
    let pending = "FROM matter_inbox WHERE owner=? AND agent=? AND mid=? AND consumed=0
        AND claim IS NULL AND stamp<=? AND json_extract(doc,'$.context_join_id') IS NULL
        AND json_extract(doc,'$.single_input') IS NULL";
    let (total, marked): (i64, i64) = c.query_row(
        &format!("SELECT COUNT(*),COUNT(CASE WHEN marked=1 THEN 1 END) {pending}"),
        params![owner, agent, mid, position],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut sql = format!("SELECT doc {pending}");
    if args["filter"] == "marked" {
        sql.push_str(" AND marked=1")
    }
    if let Some(seqs) = args["seqs"].as_array() {
        let numbers = seqs
            .iter()
            .map(|v| {
                v.as_i64()
                    .filter(|n| *n > 0)
                    .map(|n| n.to_string())
                    .ok_or_else(|| invalid("invalid Inbox seq"))
            })
            .collect::<Result<Vec<_>>>()?;
        if numbers.is_empty() {
            sql.push_str(" AND 1=0")
        } else {
            sql.push_str(&format!(" AND ordinal IN ({})", numbers.join(",")))
        }
    }
    sql.push_str(" ORDER BY ordinal DESC LIMIT ?");
    let limit = args["limit"].as_i64().unwrap_or(20);
    let mut items = fetch_many(c, &sql, params![owner, agent, mid, position, limit])?;
    items.reverse();
    let mut result = vec![];
    for e in items {
        if pull {
            let n=c.execute("UPDATE matter_inbox SET claim=? WHERE owner=? AND agent=? AND mid=? AND eid=? AND consumed=0 AND claim IS NULL",
                [field(run,"id")?,owner,agent,mid,field(&e,"event_id")?])?;
            if n == 1 {
                result.push(e["seq"].clone())
            }
        } else {
            let mut item = json!({"seq":e["seq"],"chars":e["chars"],"marked":e["marked"]});
            if e["marked"] == true {
                item["attention"] = e["attention"].clone()
            }
            result.push(item);
        }
    }
    if pull {
        Ok(json!({"snapshot":token,"accepted":result}))
    } else {
        run["inbox_snapshot"] = json!(token);
        Ok(json!({"snapshot":token,"total":total,"marked":marked,"items":result}))
    }
}
fn start(c: &Connection, owner: &str, agent: &str, sid: &str, request: &Value) -> Result<Value> {
    let mut spec =
        json!({"matter_id":id("matter"),"title":request["title"],"goal":request["goal"]});
    let separate = request["placement"] == "separate";
    if !separate {
        spec["session_id"] = json!(sid)
    }
    if !separate
        && let Some(m) = current(c, owner, sid)?
        && m["reception"] == true
    {
        if m["work_scope"].is_string() {
            return workflow::claim(c, owner, m, request, field(request, "event_id")?);
        }
        return super::super::chat::claim(c, owner, agent, m, request);
    }
    let mut matter = bind(c, owner, agent, &spec)?;
    if separate {
        let source = current(c, owner, sid)?;
        if let Some(src) = source.as_ref().filter(|src| src["work_scope"].is_string()) {
            workflow::stamp(
                c,
                owner,
                &mut matter,
                field(&src, "work_source")?,
                field(&src, "work_scope")?,
            )?;
        } else if source
            .is_some_and(|src| src["initiative"].is_object() || src["private_work"] == true)
        {
            // A separate personal task has no user-facing conversation.
            // Keep it out of the ordinary Session list across handoffs.
            workflow::mark(c, owner, field(&matter, "session_id")?)?;
            matter["private_work"] = true.into();
            workflow::persist(c, owner, &matter)?;
        }
        super::super::chat::transfer(c, owner, agent, sid, &matter, request, true)?;
        inbox::enqueue(
            c,
            owner,
            &matter,
            &json!({"source_session_id":sid,"event_id":field(request,"event_id")?,
            "instruction":request["goal"],"evidence_refs":request["evidence_refs"]}),
        )?;
    }
    Ok(matter)
}

pub(crate) enum InboxNotice {
    Inspect,
    Code,
}

impl Store {
    /// Called only after all pending tool pairs have been closed. A worker
    /// takeover of the same step uses the same reminder ID and input positions.
    pub fn inbox_boundary(
        &self,
        w: &Work,
        offset: usize,
        notice: Option<InboxNotice>,
    ) -> Result<(Value, Vec<Value>)> {
        self.tx(|c| {
            let mut run=work::run_for_lease(c,w)?;
            let sid=field(&w.run,"session_id")?;
            let owner=field(&w.run,"owner")?;
            let agent=field(&w.run,"agent_id")?;
            let rid=field(&w.run,"id")?;
            if delivery::single_input(&run) {return Ok((run,vec![]));}
            let Some(m)=current(c,owner,sid)? else{return Ok((run,vec![]))};
            let mid=field(&m,"matter_id")?;
            if run["inbox_boundary"]["step"]==run["step"] {
                let pair=run["inbox_boundary"]["pair"].as_array().cloned().unwrap_or_default();
                return Ok((run,pair))
            }
            let reserved=fetch_many(c,"SELECT doc FROM matter_inbox WHERE owner=? AND agent=? AND mid=? AND consumed=0 AND claim=? ORDER BY ordinal",
                [owner,agent,mid,rid])?;
            for entry in reserved {inbox::append(c,owner,&mut run,entry,offset)?;}
            let entries=if notice.is_some() {
                fetch_many(c,"SELECT doc FROM matter_inbox WHERE owner=? AND agent=? AND mid=? AND consumed=0 AND marked=1 AND shown=0 AND claim IS NULL
                    AND json_extract(doc,'$.single_input') IS NULL ORDER BY ordinal LIMIT 20",
                    [owner,agent,mid])?
            }else{vec![]};
            let mut pair=vec![];
            if let Some(notice) = notice && !entries.is_empty(){
                let mut seqs=vec![];
                let mut sources=vec![];
                for entry in entries {
                    let seq=entry["seq"].as_i64().ok_or_else(||invalid("invalid Inbox ordinal"))?;
                    seqs.push(seq);
                    sources.push(json!({"event_id":entry["event_id"],"source_session_id":entry["source_session_id"],"seq":seq}));
                    c.execute("UPDATE matter_inbox SET shown=1 WHERE owner=? AND agent=? AND mid=? AND ordinal=?",
                        params![owner,agent,mid,seq])?;
                }
                let options=json!({"filter":"marked","seqs":seqs});
                let status=inspect(c,&m,&mut run,&options,false)?;
                let cid=id("host_mark");
                let (tool,fun,args)=match notice {
                    InboxNotice::Inspect => ("remote_agent.inspect","remote_agent_inspect",json!({"resource":"matter","view":"inbox","filter":"marked","seqs":seqs})),
                    InboxNotice::Code => {
                        // The only interpolated values are host-issued positive integers.
                        let indices=seqs.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
                        let args=json!({"code":format!("return tools.call('inbox_status', {{filter='marked',seqs={{{indices}}}}})")});
                        ("code_exec","code_exec",args)
                    }
                };
                let request=json!({"role":"assistant","content":null,"tool_calls":[{"id":cid,"type":"function","function":{"name":fun,"arguments":args.to_string()}}]});
                let result=json!({"role":"tool","tool_call_id":cid,"content":status.to_string()});
                let call=create(c,owner,"tool_call",&cid,Some(rid),json!({"tool_id":tool,"entry":"host","initiator":"host","operation":"inbox_status","arguments":args,
                    "run_id":rid,"session_id":sid,"step":run["step"],"matter_id":mid,"sources":sources,"status":"completed","result":status}))?;
                emit(c,owner,"tool.call_requested",json!({"call_id":cid,"run_id":rid,"session_id":sid,"initiator":"host"}))?;
                work::tool_history(c,owner,&run,&call,&status)?;
                pair=vec![request,result];
            }
            run["inbox_boundary"]=json!({"step":run["step"],"pair":pair});
            save(c,"run",&run)?;
            Ok((run,pair))
        })
    }

    pub fn matter_tool(&self, w: &Work, cid: &str, max_rounds: Option<u64>) -> Result<Value> {
        self.tx(|c| {
            let mut run = work::run_for_lease(c, w)?;
            let owner = field(&w.run, "owner")?;
            let sid = field(&w.run, "session_id")?;
            let agent = field(&w.run, "agent_id")?;
            let mut call = load(c, owner, "tool_call", cid)?;
            let raw = field(&call, "tool_id")?;
            let unified = raw.starts_with("remote_agent.");
            let mut input = call["arguments"].clone();
            let operation = call["arguments"]["operation"].as_str().unwrap_or("");
            let name = match raw {
                "remote_agent.dispatch"
                    if matches!(
                        operation,
                        "start_matter" | "forward_to_matter" | "resume_matter"
                    ) =>
                {
                    operation
                }
                "remote_agent.control"
                    if matches!(
                        operation,
                        "set_matter_model"
                            | "set_matter_status"
                            | "pull_messages"
                            | "arrange"
                            | "review"
                    ) =>
                {
                    operation
                }
                "remote_agent.inspect"
                    if input["resource"] == "matter" && input["view"] == "inbox" =>
                {
                    "inbox_status"
                }
                _ if !unified && NAMES.contains(&raw) => raw,
                _ => return Err(StoreError::NotFound),
            };
            if call["run_id"] != run["id"]
                || unified && run["agent_snapshot"]["work_mode"] != "matter"
            {
                return Err(StoreError::NotFound);
            }
            if call["status"] == "completed" {
                return Ok(call["result"].clone());
            }
            if call["status"] != "pending" {
                return Err(conflict("Matter call is not pending"));
            }
            if unified {
                let data = input
                    .as_object_mut()
                    .ok_or_else(|| invalid("expected Matter arguments"))?;
                for k in ["operation", "resource", "view", "target"] {
                    data.remove(k);
                }
                if matches!(name, "start_matter" | "forward_to_matter")
                    && !data.contains_key("event_id")
                {
                    let events = run["inputs"]
                        .as_array()
                        .ok_or_else(|| invalid("no current input"))?;
                    if events.len() != 1 {
                        return Err(invalid("choose an input event_id"));
                    }
                    data.insert("event_id".into(), events[0]["id"].clone());
                }
                if matches!(
                    name,
                    "set_matter_status" | "forward_to_matter" | "set_matter_model"
                ) && let Some(mid) = input["matter_id"].as_str()
                {
                    let m = lookup(c, owner, agent, mid)?;
                    workflow::ensure_local(c, owner, agent, sid, &m)?;
                    if name == "forward_to_matter" && workflow::closed(&m) {
                        return Err(conflict("Resume the Matter before forwarding"));
                    }
                }
            }
            let args = &input;
            let mut result = match name {
                "arrange" | "review" | "resume_matter" => {
                    initiative::action(c, owner, &mut run, name, args)?
                }
                "set_matter_status" => {
                    keys(args, &["matter_id", "status", "expected_revision"])?;
                    let m = if let Some(mid) = args["matter_id"].as_str() {
                        lookup(c, owner, agent, mid)?
                    } else {
                        current(c, owner, sid)?.ok_or(StoreError::NotFound)?
                    };
                    let rev = args["expected_revision"]
                        .as_i64()
                        .or_else(|| {
                            if args.get("matter_id").is_none()
                                && args.get("expected_revision").is_none()
                            {
                                m["revision"].as_i64()
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| invalid("expected_revision required"))?;
                    if workflow::closed(&m)
                        && m["session_id"] == sid
                        && run["matter_revision"] != m["revision"]
                    {
                        return Err(conflict("Matter paused or completed during this Run"));
                    }
                    workflow::status_in(c, owner, m, field(args, "status")?, rev)?
                }
                "context.fork" | "context.join" => {
                    let receipt = self.context_action(c, &mut run, &call)?;
                    save(c, "run", &run)?;
                    receipt
                }
                "start_matter" => {
                    let mut m = start(c, owner, agent, sid, args)?;
                    if unified {
                        initiative::claimed(c, owner, &mut m, &mut run, args)?;
                    }
                    if unified && run["chat_input"] == true {
                        m["matter_mode"] = true.into();
                        c.execute(
                            "UPDATE matters SET doc=? WHERE owner=? AND agent=? AND mid=?",
                            params![m.to_string(), owner, agent, field(&m, "matter_id")?],
                        )?;
                    }
                    if let Some(model) = args.get("initial_model") {
                        keys(model, &["model", "fallbacks"])?;
                        m["model_override"] = self.authorize_model(c, owner, agent, model)?;
                        c.execute(
                            "UPDATE matters SET doc=? WHERE owner=? AND agent=? AND mid=?",
                            params![m.to_string(), owner, agent, field(&m, "matter_id")?],
                        )?;
                    }
                    if args["placement"] == "separate" {
                        workflow::delegate_reply(c, owner, &mut run, &m, args)?;
                        self.admit_inbox(c, owner, &m, max_rounds)?;
                        m["receipt"] = inbox::receipt(
                            c,
                            owner,
                            agent,
                            field(&m, "matter_id")?,
                            field(args, "event_id")?,
                        )?;
                    }
                    m
                }
                "set_matter_model" => {
                    let mid = field(args, "matter_id")?;
                    let mut request = args.clone();
                    request.as_object_mut().unwrap().remove("matter_id");
                    self.set_model_in(c, owner, agent, mid, &request)?
                }
                "forward_to_matter" => {
                    let mid = field(args, "matter_id")?;
                    let mut request = args.clone();
                    request.as_object_mut().unwrap().remove("matter_id");
                    request["source_session_id"] = json!(sid);
                    let m = lookup(c, owner, agent, mid)?;
                    if !unified
                        && (m["work_scope"].is_string()
                            || current(c, owner, sid)?
                                .is_some_and(|src| src["work_scope"].is_string()))
                    {
                        workflow::ensure_local(c, owner, agent, sid, &m)?;
                        if workflow::closed(&m) {
                            return Err(conflict("Resume the Matter before forwarding"));
                        }
                    }
                    super::super::chat::transfer(c, owner, agent, sid, &m, args, false)?;
                    request.as_object_mut().unwrap().remove("continue_exchange");
                    request.as_object_mut().unwrap().remove("retain_reply");
                    inbox::enqueue(c, owner, &m, &request)?;
                    workflow::delegate_reply(c, owner, &mut run, &m, args)?;
                    self.admit_inbox(c, owner, &m, max_rounds)?;
                    self.matter_receipt_in(c, owner, agent, mid, field(args, "event_id")?)?
                }
                _ => {
                    let m =
                        current(c, owner, sid)?.ok_or_else(|| invalid("Session has no Matter"))?;
                    let receipt = inspect(c, &m, &mut run, args, name == "pull_messages")?;
                    save(c, "run", &run)?;
                    receipt
                }
            };
            if run["chat_input"] == true
                && (name == "forward_to_matter"
                    || (name == "start_matter" && args["placement"] == "separate"))
            {
                let here = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_receipts WHERE eid=? AND reply_mid=?)",
                    [field(&run, "chat_event_id")?, field(&run, "matter_id")?],
                    |r| r.get::<_, bool>(0),
                )?;
                result["coordinating_here"] = here.into();
            }
            if matches!(
                name,
                "start_matter" | "set_matter_status" | "set_matter_model"
            ) && let Some(m) = current(c, owner, sid)?
                && result["matter_id"] == m["matter_id"]
                && run["matter_revision"] != m["revision"]
            {
                run["matter_id"] = m["matter_id"].clone();
                run["matter_revision"] = m["revision"].clone();
                save(c, "run", &run)?;
            }
            if unified {
                for key in [
                    "session_id",
                    "previous_session_id",
                    "source_session_id",
                    "work_scope",
                    "work_source",
                    "claimed_event",
                ] {
                    if let Some(obj) = result.as_object_mut() {
                        obj.remove(key);
                    }
                    if let Some(obj) = result.get_mut("receipt").and_then(Value::as_object_mut) {
                        obj.remove(key);
                    }
                }
                if run["transferred_to"].is_string() {
                    result["coordinating_matter_id"] = run["transferred_to"].clone();
                    if name == "forward_to_matter" || name == "start_matter" && args["placement"] == "separate" {
                        result["coordination"] = json!("The receiving Matter takes care of this work and its communication in another Run. Avoid repeating its part. If nothing else is needed, finish privately.");
                    }
                }
                if name == "start_matter" && result["private_work"] == true
                    && let Some(receipt) = result["receipt"].as_object_mut()
                {
                    // A child may be queued behind the very review that created
                    // it. Return the transfer receipt, not a Run to poll.
                    receipt.retain(|k,_| matches!(k.as_str(),"matter_id"|"event_id"|"state"|"seq"|"reason"));
                    result["next"] = json!("Independent work is scheduled. This receipt confirms handoff only. Finish this review without waiting, polling or repeating it.");
                }
            }
            call["status"] = "completed".into();
            call["result"] = result.clone();
            save(c, "tool_call", &call)?;
            work::tool_history(c, owner, &run, &call, &result)?;
            Ok(result)
        })
    }
}
