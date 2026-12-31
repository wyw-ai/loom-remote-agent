//! Local and remote Agent contracts.
use super::*;
fn access_schema() -> Value {
    let text=json!({"type":"string","minLength":1,"maxLength":512});
    json!({"type":"object","additionalProperties":false,
        "description":"Manage your own tool permissions. Call alone. Find exact ref and action IDs with remote_agent_inspect(resource=capability, view=discover) or view=access for administrator and built-in tools. For both allow and ask use operation=acquire with ref, actions and reason. An allowed tool activates without asking. For ask, request one tool and wait for the user's actual reply. On a trusted reply use request_id and operation allow or deny. Deny means this time only. Use ban only on explicit prohibition, unban to lift it back to ask. Decisions persist across conversations. Never request a banned tool.",
        "properties":{"ref":text,"actions":{"type":"array","items":text,"minItems":1,"maxItems":64,"uniqueItems":true},
        "operation":{"type":"string","enum":["acquire","allow","deny","ban","unban"]},
        "reason":text,"request_id":text},
        "oneOf":[{"required":["ref","actions"],"properties":{"operation":{"enum":["acquire","ban","unban"]}},"not":{"required":["request_id"]}},
        {"required":["request_id","operation"],"properties":{"operation":{"enum":["allow","deny","ban"]}},"not":{"anyOf":[{"required":["ref"]},{"required":["actions"]},{"required":["reason"]}]}}]})
}
// A delegated caller may propose one tool for a named Agent, but may
// never submit evidence or make a decision on behalf of a local user.
pub(crate) fn published_schema(action: &str, fixed: bool) -> anyhow::Result<Value> {
    if action != "access" || fixed {
        return management_schema(action, fixed);
    }
    let text = json!({"type":"string","minLength":1,"maxLength":512});
    Ok(json!({
        "type":"object","additionalProperties":false,
        "description":"Request one tool for a delegated Agent. Use an existing session_id owned by target, the exact ref and one action ID. Approval applies to this Agent across sessions. Only allow permits use. If pending, wait for the owner. Never retry a ban.",
        "properties":{
            "target":text, "session_id":text, "ref":text, "reason":text,
            "actions":{"type":"array","items":text,"minItems":1,"maxItems":1},
            "operation":{"type":"string","const":"acquire"}
        },
        "required":["target","session_id","ref","actions","reason"]
    }))
}

pub(crate) fn management_schema(action: &str, fixed: bool) -> anyhow::Result<Value> {
    let (required, optional, description) = match (action, fixed) {
        ("inspect", false) => (
            "",
            "resource target view query fields kind cursor limit toolset connection host",
            "Read visible agent, session, run, capability or runtime details. Use view list/get/history/capabilities/tools/toolsets/models/workspaces/apps/plugins/plugin/docs. Omit target to list, or use self for this Agent.",
        ),
        ("access", false) => return Ok(access_schema()),
        ("preview", false) => (
            "resource operation",
            "target desired revision routing_cases",
            "Plan a change, without applying it. For agent creation supply desired.name, optional description, model and capabilities (array of needs). For session creation target is the Agent. Review missing/choices before applying.",
        ),
        ("apply", false) => (
            "plan_ref",
            "",
            "Apply a ready preview once. If stale, preview the change again.",
        ),
        ("dispatch", true) => (
            "content",
            "occasion_key",
            "Send to the bound Agent. It chooses the Session. A receipt only confirms acceptance.",
        ),
        ("dispatch", false) => (
            "content",
            "target session_id occasion_key",
            "Send work to a target Agent, or continue a specific session_id. Track the returned operation_id for the outcome.",
        ),
        ("control", false) => (
            "operation",
            "run_id input target",
            "Stop or continue a Run by run_id, or refresh_catalog for a connection (target).",
        ),
        ("track", false) => (
            "",
            "operation_id run_id session_id agent_id status cursor limit wait view",
            "Follow an operation_id or run_id. Use view runs/events for scoped history. A pending status is not a final result.",
        ),
        _ => anyhow::bail!("unsupported management action or fixed binding"),
    };
    let mut props = json!({});
    for key in required
        .split_whitespace()
        .chain(optional.split_whitespace())
    {
        props[key] = match key {
            "resource" if action == "preview" => {
                json!({"type":"string", "enum":["agent","session","runtime"]})
            }
            "resource" => {
                json!({"type":"string", "enum":["agent","session","run","capability","runtime"]})
            }
            "operation" if action == "control" => {
                json!({"type":"string","enum":["stop","continue","refresh_catalog"]})
            }
            "operation" => {
                json!({"type":"string","enum":["create","update","restore","delete","install_plugin","update_plugin"]})
            }
            "desired" => {
                json!({"type":"object","description":"Only changed fields. Use names or capability descriptions. Do not supply caller/owner identity."})
            }
            "fields" => {
                json!({"type":"array","items":{"type":"string","minLength":1},"uniqueItems":true})
            }
            "routing_cases" => json!({"type":"array","items":{"type":"object"}}),
            "limit" => json!({"type":"integer","minimum":1,"maximum":100}),
            "occasion_key" => json!({"oneOf":[{"type":"string","maxLength":512},
                {"type":"array","minItems":1,"maxItems":32,"items":{"type":"string","minLength":1,"maxLength":512}}]}),
            "wait" => json!({"type":"boolean"}),
            "query" | "input" => json!({"type":"string"}),
            _ => json!({"type":"string","minLength":1}),
        };
    }
    let mut schema = json!({"type":"object","description":description,"additionalProperties":false,
        "properties":props,"required":required.split_whitespace().collect::<Vec<_>>()});
    if action == "dispatch" && !fixed {
        schema["oneOf"] = json!([
            {"required":["target"],"not":{"required":["session_id"]}},
            {"required":["session_id"],"not":{"anyOf":[{"required":["target"]},{"required":["occasion_key"]}]}}
        ]);
    }
    Ok(schema)
}

// These are authorization scopes, never client-provided commands. Each accepted
// resource/view or resource/operation maps to a single, non-overlapping scope.
pub(super) fn operation(action: &str, args: &Value) -> Result<&'static str> {
    let target = args.get("target").is_some();
    let view = args["view"].as_str().unwrap_or("");
    let op = args["operation"].as_str().unwrap_or("");
    let resource = args["resource"].as_str().unwrap_or("agent");
    let scope = match action {
        "access" => match op {
            "" | "acquire" => "capability.acquire",
            _ => return Err(invalid("unsupported capability operation")),
        },
        "inspect" => match (resource, view, target) {
            ("agent", "" | "list", false) => "agent.list",
            ("agent", "" | "get", true) => "agent.read",
            ("agent", "history", true) => "agent.history",
            ("agent", "capabilities", true)
            | ("capability", "" | "list" | "apps" | "capabilities", _) => "capability.apps",
            ("capability", "tools", _) => "capability.tools",
            ("capability", "toolsets", _) => "capability.toolsets",
            ("capability", "workspaces", _) => "capability.workspaces",
            ("capability" | "runtime", "models", _) => "capability.models",
            ("runtime", "plugins", _) => "runtime.plugins",
            ("runtime", "plugin", true) => "runtime.plugin",
            ("session", "" | "list", false) | ("session", "list", true) => "session.list",
            ("session", "" | "get", true) => "session.read",
            ("run", "" | "list", false) => "run.list",
            ("run", "" | "get", true) => "run.read",
            (_, "docs", _) => "runtime.docs",
            _ => return Err(invalid("unsupported resource or view")),
        },
        "preview" | "apply" => match (resource, op, target) {
            ("agent", "create", false) => "agent.create",
            ("agent", "update", true) => "agent.update",
            ("agent", "delete", true) => "agent.delete",
            ("agent", "restore", true) if args["revision"].is_string() => "agent.restore",
            ("session", "create", true) => "session.create",
            ("session", "update", true) => "session.update",
            ("runtime", "install_plugin", false) => "runtime.install_plugin",
            ("runtime", "update_plugin", true) => "runtime.update_plugin",
            _ => return Err(invalid("unsupported operation or missing target")),
        },
        "dispatch" if args["session_id"].is_string() => "session.dispatch",
        "dispatch" => "agent.dispatch",
        "control" => match op {
            "stop" | "continue" if args["run_id"].is_string() && !target => "run.control",
            "refresh_catalog" if args.get("run_id").is_none() => "runtime.refresh",
            _ => return Err(invalid("invalid control target")),
        },
        "track" => match view {
            "events" => "run.events",
            "runs" | "list" => "run.list",
            "" | "get" if args["run_id"].is_string() || args["operation_id"].is_string() => {
                "run.read"
            }
            "" => "run.list",
            _ => return Err(invalid("invalid tracking view")),
        },
        _ => return Err(StoreError::NotFound),
    };
    Ok(scope)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegated_access_requires_a_session_and_cannot_assert_local_consent() {
        let remote =
            jsonschema::validator_for(&published_schema("access", false).unwrap()).unwrap();
        assert!(published_schema("access", true).is_err());
        let request = json!({"target":"writer", "session_id":"meeting", "ref":"editor",
            "actions":["draft"], "reason":"prepare a summary"});
        assert!(remote.is_valid(&request));
        assert_eq!(operation("access", &request).unwrap(), "capability.acquire");
        for key in ["target", "session_id", "ref", "actions", "reason"] {
            let mut missing = request.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(!remote.is_valid(&missing));
        }
        for key in ["evidence", "scope", "resource", "request_id", "new_file", "duration_seconds"] {
            let mut extra = request.clone();
            extra[key] = "unexpected".into();
            assert!(!remote.is_valid(&extra));
        }
        let mut modified = request.clone();
        modified["actions"] = json!(["draft", "delete"]);
        assert!(!remote.is_valid(&modified));
        let mut modified = request;
        for op in ["allow", "deny", "ban", "ask", "release", "revoke"] {
            modified["operation"] = op.into();
            assert!(!remote.is_valid(&modified));
            assert!(operation("access", &modified).is_err());
        }
    }
}
