use super::*;

impl Store {
    // A proposal must name one tool visible to the delegated Agent in its own
    // session. Validate against the live catalog without installing anything
    // in that session or changing the caller's own rights.
    pub(crate) fn external_request(
        &self,
        c: &Connection,
        owner: &str,
        args: &Value,
        binding: &str,
    ) -> Result<Value> {
        let agent = field(args, "target")?;
        let sid = field(args, "session_id")?;
        let session = load(c, owner, "session", sid)?;
        if session["agent_id"] != agent || session.get("_selection_version").is_some() {
            return Err(StoreError::NotFound);
        }
        if field(args, "reason")?.trim().is_empty()
            || args["actions"].as_array().is_none_or(|ops| ops.len() != 1)
        {
            return Err(StoreError::Invalid(
                "specify the purpose and one tool".into(),
            ));
        }
        let catalog = self.catalog.as_ref().ok_or(StoreError::NotFound)?;
        let tools = catalog
            .tools_with_pinned_oi(owner, false, agent, &[])
            .map_err(|_| StoreError::NotFound)?;
        if !tools
            .as_array()
            .is_some_and(|ts| ts.iter().any(|t| t["id"] == "remote_agent.access"))
        {
            return Err(StoreError::NotFound);
        }
        let key = field(args, "ref")?;
        let member = args["actions"][0].as_str().ok_or(StoreError::NotFound)?;
        // This external member does not delegate the owner's RA management
        // tools. It accepts only exact, currently published instance actions.
        if matches!(key, "admin" | "builtin") {
            return Err(StoreError::NotFound);
        }
        let inventory = catalog
            .permission_inventory(owner, agent)
            .map_err(|_| StoreError::NotFound)?;
        let tool = inventory
            .iter()
            .find(|t| t["ref"] == key && t["actions"] == args["actions"])
            .ok_or(StoreError::NotFound)?;
        let status = tool_state(c, owner, agent, key, member, field(tool, "status")?)?;
        let mut result = json!({"ref":key,"actions":[member],"status":status,"pending":false});
        if status != "ask" {
            return Ok(result);
        }
        let review = json!({"ref":key,"members":[member],"reason":args["reason"],
            "name":tool["name"],"host_name":tool["host_name"]});
        let source = json!({"remote":binding,"session_id":sid,"source":"remote-agent"});
        let row = request_tool(c, owner, agent, &review, &source)?;
        result["pending"] = row["pending"].clone();
        // A pending request from a different conversation is not this
        // caller's receipt. Never expose its reason, sender or identifier.
        if current(c, owner, agent, key, member)?.is_some_and(|r| r["proposal"] == source) {
            result["request_id"] = row["request_id"].clone();
        }
        Ok(result)
    }
}
