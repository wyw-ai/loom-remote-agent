//! Tool authorization is independent of whether a route is loaded in a Run.
use super::*;
use crate::store::permits;
type States = BTreeMap<(String, String), String>;
impl Catalog {
    pub(super) fn peer_selections(&self, owner: &str, agent: &str) -> R<Value> {
        let agents = self.list_agents(owner, false)?;
        let refs: Vec<_> = array(&agents)
            .filter(|a| a["id"] != agent && !modes::full(a))
            .flat_map(|a| array(&a["allowed_selection"]).cloned())
            .collect();
        Ok(Value::Array(refs))
    }
    pub(super) fn tool_overrides(&self, agent: &Value) -> R<States> {
        let (Some(owner), Some(aid)) = (agent["owner"].as_str(), agent["id"].as_str()) else {
            return Ok(States::new());
        };
        permits::overrides(&self.db()?, owner, aid).map_err(err)
    }
    pub(crate) fn elevated(&self, agent: &Value, tool: &str) -> R<bool> {
        Ok(self
            .tool_overrides(agent)?
            .get(&("admin".into(), tool.into()))
            .map_or_else(|| modes::full(agent), |s| s == "allow"))
    }
    pub(super) fn local_permissions(&self, a: &Value, states: &States) -> Vec<Value> {
        let mut out = vec![];
        let limit = a["owner"].as_str().and_then(|o| self.builtin_limits.get(o));
        let mut add = |key: &str, label: &str, member: &str, base: bool| {
            if limit.is_some_and(|l| !l.contains(member))
                || includes(&a["basic_tools_disabled"], member)
            {
                return;
            }
            let status = states
                .get(&(key.into(), member.into()))
                .map(String::as_str)
                .unwrap_or(if base { "allow" } else { "ask" });
            out.push(
                json!({"ref":key,"name":label,"actions":[member],"status":status,"pending":false}),
            );
        };
        for tool in agent_tools::NAMES
            .iter()
            .copied()
            .filter(|id| *id != "remote_agent.access")
        {
            add("admin", "Agent 管理", tool, modes::full(a));
        }
        add("builtin", "RA 单聊", "send_direct_message", true);
        for &tool in AUTHOR.iter().chain(SETTINGS) {
            let base = modes::full(a)
                || includes(&a["grants"]["operations"], tool)
                || matches!(tool, "harness.docs" | "harness.inspect")
                    && array(&a["tools"]).any(|v| {
                        v == tool || v["tool"] == tool || v["toolset"] == "plugins.authoring"
                    });
            add("builtin", "内置工具", tool, base);
        }
        out
    }
    pub(crate) fn local_tool_review(&self, run: &Value, args: &Value) -> R<Value> {
        let agent = self.get_agent(string(run, "owner")?, false, string(run, "agent_id")?)?;
        let list = self.local_permissions(&agent, &self.tool_overrides(&agent)?);
        let item = list
            .iter()
            .find(|t| t["ref"] == args["ref"] && t["actions"] == args["actions"])
            .ok_or("unknown tool; check inspect view=access")?;
        if item["status"] == "ban" {
            return Err("tool banned. Do not request it".into());
        }
        if item["status"] == "ask" && args["reason"].as_str().is_none_or(|v| v.trim().is_empty()) {
            return Err("explain the purpose of access".into());
        }
        Ok(
            json!({"ref":item["ref"],"members":item["actions"],"actions":item["actions"],"name":item["name"],
            "reason":args["reason"],"needs_admin":item["status"]=="ask","identity":[agent["revision"],item["actions"]]}),
        )
    }
    pub(crate) fn permission_inventory(&self, owner: &str, aid: &str) -> R<Vec<Value>> {
        self.scoped_permissions(owner, aid, false)
    }
    pub(crate) fn scoped_permissions(
        &self,
        owner: &str,
        aid: &str,
        local_only: bool,
    ) -> R<Vec<Value>> {
        let a = self.get_agent(owner, false, aid)?;
        let mut out = self.local_permissions(&a, &self.tool_overrides(&a)?);
        if !local_only && self.access_enabled(&a) {
            let run = json!({"owner":owner,"agent_id":aid});
            for group in self.tool_inventory(&run, &json!({}))? {
                for action in array(&group["actions"]) {
                    out.push(json!({"ref":group["ref"],"name":group["name"],"host_name":group["host_name"],"actions":[action["id"]],"status":action["status"],"pending":false}));
                }
            }
        }
        for row in &mut out {
            row["id"] = permits::tool_id(
                owner,
                aid,
                string(row, "ref")?,
                row["actions"][0].as_str().ok_or("missing action")?,
            )
            .into();
            row["agent_id"] = aid.into();
        }
        Ok(out)
    }
    pub(crate) fn filter_policy(&self, owner: &str, aid: &str, tools: &mut Vec<Value>) -> R<()> {
        if !tools
            .iter()
            .any(|t| t["source"] == "oi" || t["id"] == "send_direct_message")
        {
            return Ok(());
        }
        let states = permits::overrides(&self.db()?, owner, aid).map_err(err)?;
        if !states.is_empty() {
            tools.retain(|t| {
                if t["source"] == "builtin" && t["id"] == "send_direct_message" {
                    return states
                        .get(&("builtin".into(), "send_direct_message".into()))
                        .is_none_or(|s| s == "allow");
                }
                t["source"] != "oi"
                    || states
                        .get(&(
                            t["capability_ref"].as_str().unwrap_or_default().into(),
                            t["binding"]["member"].as_str().unwrap_or_default().into(),
                        ))
                        .is_none_or(|s| s == "allow")
            });
        }
        Ok(())
    }
}
