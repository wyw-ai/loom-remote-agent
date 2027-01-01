use super::*;

impl Store {
    // A private conversation belongs to the pair and optional occasion. Never
    // choose a Session by title or reuse a user's unrelated work Session.
    pub(crate) fn dispatch_local(
        &self,
        work: &Work,
        target: &str,
        args: &Value,
        request: &str,
        max_rounds: Option<u64>,
    ) -> Result<Value> {
        let owner = field(&work.run, "owner")?;
        let actor = field(&work.run, "agent_id")?;
        if target == actor {
            return Err(StoreError::Invalid(
                "use session controls for your own run".into(),
            ));
        }
        let occurrence = args.get("occasion_key").cloned().unwrap_or(json!(""));
        if occurrence.to_string().len() > 514 {
            return Err(StoreError::Invalid("occasion too long".into()));
        }
        let scope = json!(["local.dispatch", actor, target, occurrence]).to_string();
        self.tx(|c|{
            let body=json!({"type":"agent.dispatch","source":"remote-agent","content":args["content"],"caller_agent_id":actor,"agent_id":target,"occasion_key":occurrence});
            let key=json!([actor,request]).to_string();
            if let Some(receipt)=replay(c,owner,"local.dispatch",Some(&key),&body)? {return Ok(serde_json::from_str(&receipt)?)}
            let event=create_event(c,owner,body.clone())?;
            let delivery=if prompt::agent_for_run(c,owner,target,None)?.0["work_mode"]=="matter" {
                self.receive_in(c,owner,target,"agent",&matter::workflow::scope("agent",&json!(scope)),&event,&json!({}),max_rounds)?
            }else{
            let sid=c.query_row("SELECT sid FROM oi_occasions WHERE owner=? AND scope=?",[owner,&scope],|r|r.get::<_,String>(0)).optional()?;
            let mut destination=json!({"agent_id":target});
            if let Some(sid)=sid{destination["session_id"]=sid.into()}
            let delivery=self.deliver_to_session(c,&event,destination,&format!("local:{key}"),max_rounds)?;
            c.execute("INSERT INTO oi_occasions(owner,scope,sid) VALUES(?,?,?) ON CONFLICT DO NOTHING",[owner,&scope,field(&delivery,"session_id")?])?;
            delivery
            };
            let receipt=json!({"operation_id":delivery["id"],"status":"accepted","agent_id":target,"run_id":delivery["run_id"],"next":"Use track with operation_id and wait=true to check the result."});
            remember(c,owner,"local.dispatch",Some(&key),&body,&receipt.to_string())?;
            Ok(receipt)
        })
    }

    pub(crate) fn own_delivery_result(&self, owner: &str, actor: &str, id: &str) -> Result<Value> {
        self.tx(|c|{
        let delivery=load(c,owner,"delivery",id)?;
        let event=load(c,owner,"event",field(&delivery,"event_id")?)?;
        if event["source"] != "remote-agent"
            || event["type"] != "agent.dispatch"
            || event["caller_agent_id"] != actor
        {
            return Err(StoreError::NotFound);
        }
        let delivery=matter::workflow::reply_delivery(c,owner,delivery)?;
        if delivery["status"] == "queued" {
            return Ok(
                json!({"operation_id":id,"agent_id":delivery["target"]["agent_id"],"status":"queued"}),
            );
        }
        let run=load(c,owner,"run",field(&delivery,"run_id")?)?;
        Ok(
            json!({"operation_id":id,"agent_id":run["agent_id"],"run_id":run["id"],"status":run["status"],"result":run.get("output").unwrap_or(&run["result"]),"error":run["error"]}),
        )
        })
    }

    // A waiting dispatch must give up its worker, also on single-worker hosts.
    pub(crate) fn wait_local_result(&self, w: &Work, cid: &str, child: &str) -> Result<bool> {
        self.tx(|c| {
            let run = work::run_for_lease(c, w)?;
            let owner = field(&run, "owner")?;
            let parent = field(&run, "id")?;
            if child == parent || load(c, owner, "tool_call", cid)?["management_waited"] == true {
                return Ok(false);
            }
            c.execute(
                "INSERT INTO management_waits(owner,call_id,parent_run,child_run,due)
                       VALUES(?,?,?,?,unixepoch()+90) ON CONFLICT DO NOTHING",
                params![owner, cid, parent, child],
            )?;
            Ok(true)
        })
    }
}

// Re-enter the pending call under its original actor and fresh grants. If the
// child needs human input the caller still receives a status after the deadline.
pub(super) fn resume_due(c: &Connection) -> Result<()> {
    let row=c.query_row("SELECT w.owner,w.call_id,w.parent_run FROM management_waits w
        LEFT JOIN objects p ON p.kind='run' AND p.owner=w.owner AND p.id=w.parent_run
        LEFT JOIN objects t ON t.kind='run' AND t.owner=w.owner AND t.id=w.child_run
        WHERE p.id IS NULL OR (json_extract(p.doc,'$.status')='waiting' AND
        (t.id IS NULL OR json_extract(t.doc,'$.status') IN('completed','failed','cancelled') OR w.due<=unixepoch()))
        OR json_extract(p.doc,'$.status') IN('completed','failed','cancelled') ORDER BY w.due LIMIT 1",
        [], |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
    let Some((owner, cid, parent)) = row else {
        return Ok(());
    };
    if c.execute("DELETE FROM management_waits WHERE call_id=?", [&cid])? == 0 {
        return Ok(());
    }
    let mut run = match load(c, &owner, "run", &parent) {
        Err(StoreError::NotFound) => return Ok(()),
        other => other?,
    };
    if run["status"] != "waiting" {
        return Ok(());
    }
    let mut call = load(c, &owner, "tool_call", &cid)?;
    call["management_waited"] = true.into();
    save(c, "tool_call", &call)?;
    if run["waiting_for"] == cid
        || run["waiting_for"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == &cid))
    {
        work::queue_awakened(c, &mut run)?;
    }
    Ok(())
}
