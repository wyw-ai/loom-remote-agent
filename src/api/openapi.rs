use serde_json::{Value, json};

const PUBLIC: &[(&str, &str)] = &[
    ("identity", "get"),
    ("console/overview", "get"),
    ("sessions/{id}/notes", "get"),
    ("sessions/{id}/notes/{note_id}", "get"),
    ("models", "get"),
    ("agent-templates", "get"),
    ("agents", "get post"),
    ("agents/{id}", "get patch delete"),
    ("agents/{id}/tools", "get"),
    ("agents/{id}/tool-options", "get"),
    ("agents/{id}/workspaces", "get"),
    ("agents/{id}/capabilities", "get"),
    ("agents/{id}/docs", "post"),
    ("sessions", "get post"),
    ("sessions/{id}", "get patch"),
    ("sessions/{id}/runs", "get"),
    ("sessions/{id}/operation-state", "get"),
    ("sessions/{id}/control", "post"),
    ("sessions/{id}/usage", "get"),
    ("sessions/{id}/context/items", "get"),
    ("sessions/{id}/context/previews", "post"),
    ("sessions/{id}/branches", "post"),
    ("context/joins/{id}", "get"),
    ("context/joins/{id}/release", "post"),
    ("agents/{id}/matters/promote", "post"),
    ("sessions/{id}/suggestions", "post"),
    ("events", "get post"),
    ("events/{id}", "get"),
    ("events/{id}/deliveries", "get post"),
    ("event-deliveries/{id}", "get"),
    ("runs", "get"),
    ("runs/{id}", "get"),
    ("runs/{id}/stream", "get"),
    ("runs/{id}/steps", "get"),
    ("runs/{id}/usage", "get"),
    ("runs/{id}/tools", "get"),
    ("runs/{id}/model-calls", "get"),
    ("runs/{id}/tool-calls", "get"),
    ("model-calls/{id}", "get"),
    ("tool-calls/{id}", "get"),
    ("tool-calls/{id}/results/{part}/content", "get"),
    ("attachments", "post"),
    ("attachments/{id}", "delete"),
    ("attachments/{id}/content", "get"),
    ("dispatches", "get post"),
    ("dispatches/{id}", "get patch"),
    ("dispatches/{id}/previews", "post"),
    ("dispatches/{id}/evaluations", "get"),
    ("dispatches/{id}/deliveries", "get"),
    ("replies/{id}", "get"),
    (
        "plugins/{instance}/subscriptions/{subscription}/events/{event}",
        "get",
    ),
    ("docs", "get"),
    ("docs/{reference}", "get"),
    ("openapi.json", "get"),
];
const ADMIN: &[(&str, &str)] = &[
    ("access-requests", "get"),
    ("agents/{id}/access", "get post"),
    ("agents/{id}/access/{rule}/allow", "post"),
    ("agents/{id}/access/{rule}/ask", "post"),
    ("agents/{id}/access/{rule}/ban", "post"),
    ("agents/{id}/access/{rule}/deny", "post"),
    ("agents/{id}/access/{rule}/remove", "post"),
    ("model-routes", "get post"),
    ("model-routes/{id}", "patch delete"),
    ("replies/{id}/retry", "post"),
    ("oi/device-invitations", "post"),
    ("oi/device-invitations/{host_id}", "get"),
    ("agents/{id}/device-apps", "get"),
    ("agents/{id}/device-apps/{channel}/{action}", "post"),
    ("workspace-managers", "get"),
    (
        "workspace-managers/{instance}/{instance_ref}/{action}",
        "post",
    ),
    ("oi/local", "get"),
    ("oi/connect", "post"),
    ("oi/pairings/{pairing_id}/complete", "post"),
    ("plugins", "get post"),
    ("plugins/{instance}", "get patch"),
    ("plugins/{instance}/versions", "get post"),
    ("plugins/{instance}/versions/{version}", "get"),
    ("settings/{instance}", "get patch"),
    ("settings/{instance}/schema", "get"),
    ("catalog/apply", "post"),
    ("catalog/diagnostics", "get"),
    ("catalog/packages", "get"),
    ("catalog/tools", "get post"),
    ("catalog/tools/{id}", "patch"),
    ("catalog/toolsets", "get post"),
    ("catalog/toolsets/{id}", "patch"),
    ("plugins/{instance}/refresh", "post"),
    ("plugins/{instance}/discovery", "get"),
    ("catalog/tools/{tool}/versions/{revision}", "get"),
    ("mcp/connections", "get post"),
    ("mcp/connections/{instance}/{connection}", "get patch"),
    ("mcp/connections/{instance}/{connection}/refresh", "post"),
    ("mcp/connections/{instance}/{connection}/discovery", "get"),
];
pub(super) fn document(mut paths: Value, who: &crate::config::Identity) -> Value {
    let mut routes = PUBLIC.to_vec();
    if !who.source {
        routes.push(("agents/{id}/interpret", "post"));
        routes.push(("chat", "get post"));
        routes.extend([
            ("connected-accounts/github", "get"),
            ("connected-accounts/github/login", "post"),
            ("connected-accounts/github/poll", "post"),
            ("connected-accounts/github/logout", "post"),
        ]);
        routes.push(("runs/{id}/host-observation", "post"));
    }
    if !who.source || who.admin {
        routes.push(("sessions/{id}/wakeups", "get post"));
        routes.extend([
            ("agents/{id}/work", "get post"),
            ("agents/{id}/work/read", "post"),
            ("direct-inbox", "get"),
            ("agents/{id}/initiative", "get post"),
            ("agents/{id}/event-sources", "get"),
            ("agents/{id}/matters/{matter_id}/watches", "get"),
            ("agents/{id}/matters/{matter_id}/watches/{watch_id}", "post"),
            ("agents/{id}/usage", "get"),
            ("agents/{id}/matters", "get post"),
            ("agents/{id}/matters/{matter_id}", "get"),
            ("agents/{id}/matters/{matter_id}/handoff", "post"),
            ("agents/{id}/matters/{matter_id}/model", "post"),
            ("agents/{id}/matters/{matter_id}/status", "post"),
            ("agents/{id}/matters/{matter_id}/inbox", "get post"),
        ]);
    }
    if who.admin {
        routes.extend_from_slice(ADMIN)
    }
    if who.approve || who.admin {
        routes.push(("tool-calls/{id}/approval", "post"))
    }
    if who.source {
        routes.push(("tool-calls/{id}/results", "post"))
    }
    for (path, methods) in routes {
        let entry = &mut paths[format!("/api/{path}")];
        let parameters = path
            .split('/')
            .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
            .map(|s| json!({"name":s,"in":"path","required":true,"schema":{"type":"string"}}))
            .collect::<Vec<_>>();
        if !parameters.is_empty() {
            entry["parameters"] = json!(parameters);
        }
        for method in methods.split_whitespace() {
            let status = if path == "events/{id}/deliveries" && method == "post" {
                "202"
            } else {
                "200"
            };
            let mut op = json!({"responses":{status:{"description":"Success","content":{"application/json":{"schema":{}}}}}});
            if method == "get" {
                if path == "console/overview" {
                    op["summary"] = json!(
                        "Session count, Run counts by status and the six newest Sessions and Runs for the authenticated owner"
                    );
                }
                let filter = match path {
                    "runs" => Some((
                        "system_prompt_event_id",
                        "Find Runs bound to this Agent prompt event or the Run that used this effective prompt event.",
                    )),
                    "runs/{id}/model-calls" => Some((
                        "system_prompt_event_id",
                        "Find calls whose effective system message came from this event.",
                    )),
                    "events" => Some((
                        "agent_id",
                        "Filter events by Agent ID. Combine with type=agent.system_prompt_updated for base prompt history.",
                    )),
                    _ => None,
                };
                if let Some((name, description)) = filter {
                    op["parameters"] = json!([{"name":name,"in":"query","schema":{"type":"string"},"description":description}]);
                }
                if path == "agents/{id}/usage" {
                    op["summary"] = json!(
                        "Read measured model usage for one Matter, one time range, or a batch of visible Runs."
                    );
                    op["description"] = json!(
                        "Choose exactly one scope. Matter totals include all its Sessions. Time ranges use call creation times in [from_ms, to_ms). Cache rates are weighted by input tokens on calls with complete cache receipts."
                    );
                    op["parameters"] = json!([
                        {"name":"matter_id","in":"query","schema":{"type":"string"}},
                        {"name":"from_ms","in":"query","schema":{"type":"integer","format":"int64","minimum":0}},
                        {"name":"to_ms","in":"query","schema":{"type":"integer","format":"int64","minimum":1}},
                        {"name":"run_ids","in":"query","schema":{"type":"string"},"description":"Comma-separated list of 1 to 150 Run IDs."}
                    ]);
                }
                if path == "access-requests" {
                    op["summary"] = json!(
                        "Pending Run access requests for this administrator's account. Approve or deny via tool-calls/{id}/approval with the unchanged arguments."
                    );
                    op["parameters"] = json!([
                        {"name":"agent_id","in":"query","schema":{"type":"string"},"description":"Match the Agent that owns the Run."},
                        {"name":"chat_scope","in":"query","schema":{"type":"string"},"description":"Only requests whose Run has this exact Chat return address."}
                    ]);
                    op["responses"]["200"]["content"]["application/json"]["schema"] = json!({
                        "type":"array","items":{"type":"object","required":["id","agent_id","session_id","run_id","arguments","access_review"],
                        "properties":{"id":{"type":"string"},"agent_id":{"type":"string"},"session_id":{"type":"string"},
                          "run_id":{"type":"string"},"chat_scope":{"type":"string"},"arguments":{"type":"object"},"access_review":{"type":"object"}}}
                    });
                }
                if path == "sessions" {
                    op["parameters"] = json!([
                        {"name":"agent_id","in":"query","schema":{"type":"string"},"description":"Filter sessions by Agent ID."},
                        {"name":"include","in":"query","schema":{"type":"string","enum":["preview"]},"description":"Include first_user_preview for untitled sessions with user text. The first message is flattened to at most 48 Unicode characters."}
                    ]);
                }
                if path == "agents/{id}/tool-options" {
                    op["summary"] = json!(
                        "List authorized tools and toolset members available for binding, including unbound tools. Workspace-managed tools are excluded."
                    );
                }
                if path == "agents/{id}/tools" {
                    op["summary"] = json!(
                        "List tools configured for this Agent across all Matters and Sessions"
                    );
                }
            }
            if path == "runs/{id}/stream" {
                op = json!({
                    "summary":"Stream provisional assistant text for one Run",
                    "description":"Read ordered Server-Sent Events. A new attempt_started replaces earlier text for the same model_call_id. Append text_delta.text for that attempt. attempt_discarded invalidates its text. attempt_finished commits atomically with the completed ModelCall. Read its finish_reason immediately to distinguish progress from a final answer. Use the Run for the final delivery outcome, including on run_end after cancellation or failure. A tool-only call can finish without text.",
                    "parameters":[
                        {"name":"Last-Event-ID","in":"header","schema":{"type":"string"},"description":"Resume after this event ID. Takes precedence over after."},
                        {"name":"after","in":"query","schema":{"type":"string"},"description":"Exclusive cursor. Omit to replay from the beginning."}
                    ],
                    "responses":{
                        "200":{"description":"attempt_started, text_delta, attempt_finished, attempt_discarded, then run_end when the Run reaches a terminal state","content":{"text/event-stream":{"schema":{"type":"string"}}}},
                        "204":{"description":"The supplied cursor already includes run_end"},
                        "400":{"description":"Invalid cursor"},"401":{"description":"Missing credential"},
                        "404":{"description":"Run not accessible"}
                    }
                });
            }
            if matches!(method, "post" | "patch") {
                op["requestBody"] =
                    json!({"content":{"application/json":{"schema":{"type":"object"}}}});
            }
            if path == "agents/{id}/access" && method == "get" {
                op["summary"] = json!(
                    "List behavior and tool rules with allow, ask or ban state and any pending requests"
                );
            }
            if method == "post" && path.starts_with("agents/{id}/access") {
                let schema = if path == "agents/{id}/access" {
                    op["summary"] = json!(
                        "Create a persistent behavior rule. Describe the action without permission words."
                    );
                    json!({"type":"object","additionalProperties":false,"required":["description","status"],
                           "properties":{"description":{"type":"string","minLength":1,"maxLength":200},
                                         "status":{"enum":["allow","ask","ban"]}}})
                } else {
                    op["summary"] = json!(
                        "Update a rule. Deny declines only the pending request. Remove deletes a settled behavior."
                    );
                    json!({"type":"object","additionalProperties":false,
                           "properties":{"revision":{"type":"string","description":"Revision returned by the last read."},
                                         "request_id":{"type":"string","description":"Required exactly when a request is pending."}}})
                };
                op["parameters"] = json!([{"name":"Idempotency-Key","in":"header","required":true,"schema":{"type":"string"}}]);
                op["requestBody"] =
                    json!({"required":true,"content":{"application/json":{"schema":schema}}});
            }
            if path == "direct-inbox" {
                op["summary"] =
                    json!("Latest native direct messages and unread counts for this owner");
            }
            if path == "agents/{id}/work/read" {
                op["summary"] =
                    json!("Advance this owner's read position without dispatching a Run");
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","required":["message_id"],"properties":{"message_id":{"type":"string","minLength":1}}
                }}}});
            }
            if path == "agents/{id}/work" {
                if method == "get" {
                    op["summary"] =
                        json!("Private conversation and visible Matter summaries for one Agent");
                    op["parameters"] = json!([
                        {"name":"matter_id","in":"query","schema":{"type":"string"}},
                        {"name":"before","in":"query","description":"Exclusive native message ID cursor","schema":{"type":"string"}},
                        {"name":"summary","in":"query","schema":{"type":"string","enum":["1"]}}
                    ]);
                } else {
                    op["summary"] =
                        json!("Send to the private reception, a named Matter or a quoted event");
                    op["parameters"] = json!([{"name":"Idempotency-Key","in":"header","required":true,"schema":{"type":"string"}}]);
                    op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                        "type":"object","additionalProperties":false,"required":["content"],
                        "properties":{"content":{"type":"string","minLength":1,"maxLength":131072},"matter_id":{"type":"string"},"reply_to_event_id":{"type":"string"},"reply_to":{"type":"string","description":"A message in this same direct conversation"}},
                        "not":{"anyOf":[{"required":["matter_id","reply_to_event_id"]},{"required":["matter_id","reply_to"]},{"required":["reply_to","reply_to_event_id"]}]}
                    }}}});
                }
            }
            if path.ends_with("/watches/{watch_id}") {
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","required":["operation","expected_revision"],"additionalProperties":false,
                    "properties":{"operation":{"enum":["pause","resume","stop"]},"expected_revision":{"type":"integer","minimum":1}}
                }}}});
            }
            if path == "agents/{id}/matters/{matter_id}/status" {
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","additionalProperties":false,"required":["status","expected_revision"],
                    "properties":{"status":{"enum":["active","waiting_user","waiting_event","paused","completed"]},"expected_revision":{"type":"integer","minimum":1}}
                }}}});
            }
            if path == "tool-calls/{id}/approval" {
                op["summary"] =
                    json!("Decide the pending tool call without changing its arguments");
                op["parameters"] = json!([{"name":"Idempotency-Key","in":"header","required":true,"schema":{"type":"string"}}]);
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","required":["allow","arguments"],"properties":{
                        "allow":{"type":"boolean"},"arguments":{"description":"Exact original arguments"},
                        "reason":{"type":"string","maxLength":240,"description":"Optional single-line denial reason. Visible to the Agent. Do not include secrets."}
                    }
                }}}});
            }
            if path == "events" && method == "post" && !who.source {
                op["requestBody"]["content"]["application/json"]["schema"]["properties"] = json!({
                    "host_observation_gate":{
                        "description":"Opt this owner-provided one.* Event with host_context.data into short-lived observations on its own live Run. Omit to keep the window closed.",
                        "type":"boolean","const":true
                    },
                    "host_turn_scope":{
                        "description":"Owner-only one.* Event with host_context.data. Start a single-input Run with at most these native tools and model rounds, including the text-only final round. Tool IDs never grant access.",
                        "type":"object","additionalProperties":false,"required":["tools","max_steps"],
                        "properties":{
                            "tools":{"type":"array","uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":128,"pattern":"^[a-zA-Z0-9_.-]+$"}},
                            "max_steps":{"type":"integer","minimum":1}
                        }
                    }
                });
            }
            if path == "runs/{id}/host-observation" {
                op["summary"] = json!(
                    "Offer a short-lived observation at the next normal inference of an opted-in Run"
                );
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","additionalProperties":false,
                    "required":["agent_id","session_id","event_id","revision","observation"],
                    "properties":{"agent_id":{"type":"string"},"session_id":{"type":"string"},"event_id":{"type":"string"},
                        "revision":{"type":"integer","minimum":1},"ttl_ms":{"type":"integer","minimum":1,"maximum":3600000},
                        "observation":{"type":["object","null"],"description":"Nonempty, up to 8192 UTF-8 bytes of compact JSON. Withdraw with null and no ttl_ms."}},
                    "oneOf":[{"required":["ttl_ms"],"properties":{"observation":{"type":"object","minProperties":1}}},
                             {"not":{"required":["ttl_ms"]},"properties":{"observation":{"type":"null"}}}]
                }}}});
                op["responses"]["409"] = json!({"description":"Stale revision, changed binding or closed observation window"});
            }
            if path == "agents/{id}/interpret" {
                op["summary"] = json!(
                    "One stateless JSON interpretation using the owned Agent's default model"
                );
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","additionalProperties":false,"required":["instruction","input"],
                    "properties":{"instruction":{"type":"string","minLength":1,"description":"Up to 8192 UTF-8 bytes"},
                        "input":{"type":"object","description":"Up to 65536 bytes of compact JSON"}}
                }}}});
                op["responses"]["422"] = json!({
                    "description":"Rejected interpretation. No partial output is returned.",
                    "content":{"application/json":{"schema":{"type":"object","required":["error"],
                    "properties":{"error":{"enum":["interpret_truncated","interpret_incomplete_json","interpret_invalid_json","interpret_invalid_output"]}}}}}
                });
                op["responses"]["429"] = json!({"description":"Background capacity exhausted"});
            }
            if path == "sessions/{id}/operation-state" {
                op["summary"] = json!("Pending external operations for this Session");
                op["responses"]["200"]["content"]["application/json"]["schema"] = json!({
                    "type":"object","required":["pending","unavailable","last_run_id"],
                    "properties":{
                        "pending":{"type":"integer","minimum":0},
                        "unavailable":{"type":"boolean"},
                        "last_run_id":{"type":["string","null"]}
                    }
                });
            }
            if path == "sessions/{id}/wakeups" {
                if method == "get" {
                    op["parameters"] = json!([{"name":"key","in":"query","required":true,"schema":{"type":"string"}}]);
                } else {
                    op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":crate::store::Store::wakeup_http_schema()}}});
                    op["responses"]["409"] = json!({"description":"Conflicting key, revision or state. Read the current wakeup before editing."});
                }
                op["summary"] = json!("One-time wakeup for the authenticated owner's Session");
                op["responses"]["200"]["content"]["application/json"]["schema"] = json!({
                    "type":"object","required":["wakeup_id","wakeup_key","revision","agent_id","session_id","state","due_at","reason"],
                    "properties":{
                        "wakeup_id":{"type":"string"},"wakeup_key":{"type":"string"},
                        "revision":{"type":"integer","minimum":1},
                        "agent_id":{"type":"string"},"session_id":{"type":"string"},
                        "state":{"enum":["scheduled","cancelled","delivered"]},
                        "due_at":{"type":["string","null"],"format":"date-time"},
                        "reason":{"type":"string"},"event_id":{"type":"string"},
                        "delivery_id":{"type":"string"},"run_id":{"type":"string"},
                        "original_receipt":{"type":"object","description":"Original result on replay after a later transition"}
                    }
                });
            }
            if path == "agents/{id}" && method == "delete" {
                op["summary"] = json!(
                    "Retire an unreferenced Agent. Owner or admin only. IDs cannot be reused."
                );
                op["requestBody"] = json!({"content":{"application/json":{"schema":{
                    "type":"object","additionalProperties":false,"properties":{"expected_revision":{"type":"string"}}
                }}}});
                op["responses"]["409"] = json!({"description":"Stale revision or a Session or Run still references this Agent."});
            }
            if path == "sessions/{id}" && method == "get" {
                op["responses"]["200"]["content"]["application/json"]["schema"] = json!({
                    "type":"object","properties":{
                        "id":{"type":"string"},"session_id":{"type":"string"},
                        "agent_id":{"type":"string"},"title":{"type":"string"},
                        "revision":{"type":"string"},"version":{"type":"integer"}
                    }
                });
            }
            if path == "oi/local" {
                op["summary"] =
                    json!("Find OIS instances on the RA host and indicate existing connections");
            }
            if path == "chat" {
                if method == "get" {
                    op["summary"] =
                        json!("Chat availability, own identity, Agents and conversations");
                } else {
                    op["summary"] = json!(
                        "Act as the signed-in Chat user or manage an owned Agent's participation"
                    );
                    op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                        "type":"object","required":["action","arguments"],"additionalProperties":false,
                        "properties":{"action":{"type":"string"},"arguments":{"type":"object"}}
                    }}}});
                }
            }
            if path.starts_with("connected-accounts/github") {
                op["summary"] = json!(match path.rsplit('/').next() {
                    Some("login") =>
                        "Request a device code or confirm the configured local GitHub CLI account",
                    Some("poll") => "Check the signed-in user's pending GitHub device login",
                    Some("logout") =>
                        "Disconnect the user's GitHub account or cancel a pending login",
                    _ => "Show personal GitHub connection status for this RA owner and subject",
                });
                if path.ends_with("/login") {
                    op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                        "oneOf":[{"const":{"method":"device"}},{"const":{"method":"gh_cli","confirm":true}}]
                    }}}});
                } else if method == "post" {
                    op["requestBody"]["content"]["application/json"]["schema"] =
                        json!({"type":"object","additionalProperties":false});
                }
            }
            if path == "oi/connect" {
                op["summary"] = json!("Connect an OIS by origin or start a scoped OIS approval");
                op["requestBody"] = json!({"required":true,"content":{"application/json":{"schema":{
                    "type":"object","additionalProperties":false,"required":["url"],"properties":{
                    "url":{"type":"string","format":"uri"},"authorize":{"type":"boolean","default":false}}}}}});
                op["responses"]["200"]["description"] = json!(
                    "connected (instance) or authorization_required (pairing_id, verification_url, user_code, expires_in)"
                );
            }
            if path == "events/{id}/deliveries" && method == "post" {
                if !who.source || who.admin {
                    let props = &mut op["requestBody"]["content"]["application/json"]["schema"]["properties"];
                    props["reply_to_event_id"] = json!({"type":"string","description":"Host-resolved quoted event in this same conversation, for action=route."});
                    props["action"]["description"] = json!(
                        "Use route with target.agent_id and a trusted external event for Matter reception. Explicit Session deliveries keep their original semantics."
                    );
                }
                op["requestBody"]["content"]["application/json"]["schema"]["properties"]["delivery_contract"] = json!({
                    "type":"object","properties":{
                        "target":{"oneOf":[{"type":"string","format":"uri"},{"type":"object",
                            "properties":{"tool_id":{"type":"string"},"query_tool_id":{"type":"string"}},
                            "required":["tool_id"],"additionalProperties":false}]},
                        "capability":{"type":"string"},"when":{"type":"string"}},
                    "description":"HTTP allowlisted URL or an OI Action ID authorized for the Agent. OI requires idempotent or query_by_key with a separate query_tool_id from the same App instance."
                });
            }
            if path == "oi/pairings/{pairing_id}/complete" {
                op["summary"] = json!("Poll OIS approval and activate the authorized connection");
                op["responses"]["200"]["description"] =
                    json!("pending or connected; the RA retains the token");
                op["responses"]["410"] = json!({"description":"Pairing expired or rejected"});
            }
            if method == "post" && matches!(path, "sessions" | "sessions/{id}/branches") {
                let mut schema = json!({
                    "type":"object","properties":{
                        "id":{"type":"string"},"agent_id":{"type":"string"},"title":{"type":"string"}
                    }
                });
                if path == "sessions" {
                    op["summary"] =
                        json!("Create a Session. Each Run uses its Agent's tool configuration.");
                    schema["properties"]["session_id"] = json!({"type":"string"});
                } else {
                    op["summary"] = json!(
                        "Branch an existing Session at an inclusive history cursor, keeping the same Agent"
                    );
                    op["requestBody"]["required"] = json!(true);
                    schema["required"] = json!(["at"]);
                    schema["properties"]["at"] = json!({"oneOf":[{"type":"integer","minimum":1},{"type":"string","pattern":"^[0-9]+$"}]});
                    schema["properties"]["idempotency_key"] = json!({"type":"string"});
                }
                op["requestBody"]["content"]["application/json"]["schema"] = schema;
            }
            if matches!(
                (path, method),
                ("agents", "post") | ("agents/{id}", "patch")
            ) {
                let props =
                    &mut op["requestBody"]["content"]["application/json"]["schema"]["properties"];
                for k in ["allowed_selection", "default_selection"] {
                    props[k] = json!({"$ref":"#/components/schemas/Selection"});
                }
                props["work_mode"] = json!({"type":"string","enum":["matter","session"],"description":"New Agents default to matter. Leave unset on edit to retain the current mode."});
                props["capability_mode"] = json!({"type":"string","enum":["standard","full","custom"],"description":"Full follows authorized apps dynamically. Only an administrator can enable it."});
                props["workspace_code_mode_only"] = json!({"type":"boolean"});
                props["context_plugin"] = json!({"type":["string","null"],"description":"Plugin instance registering loom.context via register_context."});
                props["grants"]["type"] = json!("object");
            }
            if path == "agents/{id}/capabilities" {
                op["summary"] = json!("List authorized App instances and projects by stable ref");
                op["parameters"] = json!([{"name":"all","in":"query","description":"Admin only. Include assignable candidates.","schema":{"type":"boolean"}}]);
            }
            if path == "agents/{id}/docs" {
                op["summary"] = json!("Search or read OI documentation visible to this Agent");
                op["requestBody"]["content"]["application/json"]["schema"] =
                    crate::catalog::oi_docs::schema();
            }
            if path == "agents/{id}/workspaces" {
                op["summary"] = json!(
                    "List project Workspaces available through this Agent's allowed projects"
                );
            }
            if path == "sessions/{id}" && method == "patch" {
                op["summary"] = json!("Rename a Session, optionally checking its current revision");
                op["requestBody"]["required"] = json!(true);
                let schema = &mut op["requestBody"]["content"]["application/json"]["schema"];
                schema["properties"]["expected_revision"] = json!({"type":"string"});
                schema["properties"]["title"] = json!({"type":"string"});
                schema["required"] = json!(["title"]);
                schema["additionalProperties"] = json!(false);
                op["responses"]["409"] =
                    json!({"description":"Session revision changed or Session is read-only"});
            }
            entry[method] = op;
        }
    }
    json!({"openapi":"3.1.0","info":{"title":"Loom Harness","version":env!("CARGO_PKG_VERSION")},"security":[{"bearer":[]}],
        "components":{"securitySchemes":{"bearer":{"type":"http","scheme":"bearer"}},"schemas":{"Selection":{"type":"array","uniqueItems":true,"items":{
                "type":"object","additionalProperties":false,"required":["ref"],
                "properties":{"ref":{"type":"string","minLength":1},
                    "actions":{"type":"array","uniqueItems":true,"minItems":1,"items":{"type":"string","minLength":1}}}}}}},"paths":paths})
}

#[test]
fn only_agents_expose_tool_configuration() {
    let who = serde_json::from_value(json!({"owner":"user"})).unwrap();
    let paths = &document(json!({}), &who)["paths"];
    assert!(paths.get("/api/agents/{id}/tools/preview").is_none());
    assert!(paths["/api/agents/{id}/tools"]["get"].is_object());
    let request = |path: &str, method: &str| {
        &paths[path][method]["requestBody"]["content"]["application/json"]["schema"]
    };
    let agent = &request("/api/agents/{id}", "patch")["properties"];
    for key in ["allowed_selection", "default_selection"] {
        assert_eq!(agent[key]["$ref"], "#/components/schemas/Selection");
    }
    let docs = request("/api/agents/{id}/docs", "post");
    assert!(docs["properties"].get("session_id").is_none());
    for path in [
        "/api/sessions",
        "/api/sessions/{id}",
        "/api/sessions/{id}/branches",
    ] {
        assert!(!paths[path].to_string().contains("selection"));
    }
    let patch = request("/api/sessions/{id}", "patch");
    assert!(jsonschema::is_valid(patch, &json!({"title":"renamed"})));
    assert!(jsonschema::is_valid(
        patch,
        &json!({"title":"renamed","expected_revision":"s-1"})
    ));
    assert!(!jsonschema::is_valid(
        patch,
        &json!({"expected_revision":"s-1"})
    ));
    assert!(!jsonschema::is_valid(
        patch,
        &json!({"title":"renamed","selection":[]})
    ));
}
