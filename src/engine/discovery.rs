use super::*;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
mod ranking;

const DEFAULT_LIMIT: usize = 5;
const MAX_LIMIT: usize = 20;
pub(super) const REFRESH_SCOPES: [&str; 3] = ["instructions", "tools", "skills"];

pub(super) fn enabled(directory: &[Value]) -> bool {
    refreshable(directory) || progressive_hosts(directory)
}

pub(super) fn refreshable(directory: &[Value]) -> bool {
    directory.iter().any(|tool| {
        tool["source"] == "oi"
            || matches!(
                tool["id"].as_str(),
                Some("remote_agent.inspect" | "discover_capabilities" | "oi.docs")
            )
    })
}

// This bit is host-generated on each request, including after a directory
// refresh. It changes presentation only, never the selected App or its grants.
fn plain_app(t: &Value) -> bool {
    let b = &t["binding"];
    t["source"] == "oi"
        && t["direct"] != true
        && b["manager"] != true
        && b["host_manager"] != true
        && b["workspace"].is_null()
        && b["managed"].is_null()
        && b["execution"].is_null()
        && b["source"]["app"].as_str().is_some_and(|name| {
            !matches!(
                name,
                "" | "oic" | "workspace" | "code-mode" | "remote-agent"
            )
        })
        && t["target"].is_string()
        && t["model_name"]
            .as_str()
            .is_some_and(|name| !name.is_empty() && name.len() <= 64)
}

// One public function must preserve all its targets. A private destination
// keeps the entire function on RA. An invalid mapping must never cause a
// transport switch. Recompute the presentation even for a restored snapshot.
pub(super) fn present_apps(
    directory: &mut [Value],
    mut shareable: impl FnMut(&Value) -> Option<bool>,
) {
    let mut groups = HashMap::<String, Option<bool>>::new();
    for tool in directory.iter_mut().filter(|t| t["source"] == "oi") {
        if let Some(object) = tool.as_object_mut() {
            object.remove("native_app");
        }
        let Some(name) = tool["model_name"].as_str() else {
            continue;
        };
        let route = groups.entry(name.to_owned()).or_insert(Some(true));
        *route = match (*route, plain_app(tool)) {
            (Some(previous), true) => shareable(tool).map(|allowed| previous && allowed),
            _ => None,
        };
    }
    for t in directory.iter_mut().filter(|t| t["source"] == "oi") {
        if t["model_name"].as_str().and_then(|n| groups.get(n)) == Some(&Some(false)) {
            t["native_app"] = true.into();
        }
    }
}

pub(super) fn native_app(t: &Value) -> bool {
    t["source"] == "oi" && t["native_app"] == true
}

fn display_id(t: &Value) -> &Value {
    // Reveal a whole callable name together, preserving all selected targets.
    if native_app(t) {
        &t["model_name"]
    } else {
        &t["id"]
    }
}

pub(super) fn deferred(t: &Value) -> bool {
    native_app(t) || matches!(t["source"].as_str(), Some("host" | "chat")) && t["deferred"] == true
}

// An Agent with just a few delegated operations should not have to search.
pub(super) fn progressive_hosts(directory: &[Value]) -> bool {
    directory.iter().filter(|t| deferred(t)).nth(3).is_some()
}

pub(super) fn shown(tool: &Value, visible: &Value, progressive: bool) -> bool {
    !progressive
        || !deferred(tool)
        || visible
            .as_array()
            .is_some_and(|ids| ids.contains(display_id(tool)))
}

// A host can nominate one signature for the first request. Never scan
// conversation history, tool replies, transferred work or the host's snapshot.
pub(super) fn nomination<'a>(run: &Value, directory: &'a [Value]) -> Option<&'a Value> {
    let [event] = run["inputs"].as_array()?.as_slice() else {
        return None;
    };
    let hint = event["host_context"]["discovery_hint"].as_str()?;
    let text = event["content"].as_str()?;
    if run["round"].as_u64().unwrap_or_default() != 0
        || run["context_branch"].is_object()
        || event["source"] != "user"
        || event.get("source_session_id").is_some()
        || matches!(
            event["type"].as_str(),
            Some("matter.transfer" | "context.joined")
        )
        || (event["payload"].is_object() && event["payload"]["text"] != text)
        || text.len() > 16384
        || text.contains("search_tools")
        || !progressive_hosts(directory)
    {
        return None;
    }
    let words: HashSet<_> = text
        .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '.' | '-'))
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut matches = directory
        .iter()
        .filter(|tool| tool["id"].as_str().is_some_and(|id| words.contains(id)));
    let tool = matches.next()?;
    (matches.next().is_none() && tool["id"] == hint && deferred(tool) && tool["direct"] == true)
        .then_some(tool)
}

const MAX_HOST_RESULTS: usize = 8;
const MAX_DISCLOSED: usize = 2 * MAX_HOST_RESULTS;

// Retain the latest page alongside tools the model is using. Only a call
// from an accepted request can promote an already disclosed signature.
// Neither assistant prose nor a tool result can nominate another operation.
pub(super) fn remember_calls(
    active: &mut Value,
    disclosed: &Value,
    directory: &[Value],
    offered: &Value,
    calls: &[Value],
) {
    let Some(visible) = disclosed.as_array() else {
        return;
    };
    let mut recent = objects(active);
    recent.retain(|id| visible.contains(id));
    for call in calls {
        let name = &call["function"]["name"];
        if !offered
            .as_array()
            .is_some_and(|items| items.iter().any(|s| s["function"]["name"] == *name))
        {
            continue;
        }
        if let Some(t) = directory.iter().find(|t| {
            deferred(t)
                && visible.contains(display_id(t))
                && t["id"]
                    .as_str()
                    .is_some_and(|id| *name == model_name(t, id))
        }) {
            let id = display_id(t);
            recent.retain(|v| v != id);
            recent.insert(0, id.clone());
            recent.truncate(MAX_HOST_RESULTS);
        }
    }
    *active = Value::Array(recent);
}

fn retain_page(added: impl Iterator<Item = Value>, previous: &[Value], active: &Value) -> Value {
    let mut ids = Vec::new();
    for id in added {
        if !ids.contains(&id) {
            ids.push(id);
            if ids.len() == MAX_HOST_RESULTS {
                break;
            }
        }
    }
    let used = active
        .as_array()
        .into_iter()
        .flatten()
        .filter(|id| previous.contains(id));
    for id in used.chain(previous) {
        if !ids.contains(id) {
            ids.push(id.clone());
            if ids.len() == MAX_DISCLOSED {
                break;
            }
        }
    }
    Value::Array(ids)
}

// Only compare actual, freshly authorized catalog pages. A new offset,
// revision, input, or previously evicted signature is useful again. Do not
// cache or short-circuit reads or effects based on their arguments.
pub(super) fn receipt(
    run: &Value,
    transcript: &[Value],
    visible: &Value,
    request: &Value,
    result: &Value,
) -> Value {
    use sha2::{Digest, Sha256};
    let mut receipt =
        json!({"role":"tool","tool_call_id":request["id"],"content":result.to_string()});
    let Some(items) = result["items"].as_array() else {
        return receipt;
    };
    let args: Value = serde_json::from_str(request["function"]["arguments"].as_str().unwrap_or(""))
        .unwrap_or_default();
    let key = json!([
        run["tool_directory_revision"],
        run["inputs"].as_array().map(Vec::len),
        args["offset"].as_u64().unwrap_or(0),
        items.is_empty().then_some(&args),
        result
    ]);
    let fingerprint = json!(format!("{:x}", Sha256::digest(key.to_string())));
    let available = items.iter().all(|item| {
        item["available"] != "next_request"
            || visible.as_array().is_some_and(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .any(|id| item["name"] == wire_name(id))
            })
    });
    if available
        && transcript
            .iter()
            .rev()
            .any(|m| m["discovery_page"] == fingerprint)
    {
        receipt["content"] = json!(json!({"unchanged":true,"has_more":result["has_more"],
            "next_offset":result["next_offset"],
            "notice":"This authorized page adds no tools. Use an already listed operation if needed or answer with the available evidence."}).to_string());
        receipt["discovery_repeated"] = true.into();
    }
    receipt["discovery_page"] = fingerprint;
    receipt
}

/// Closing is a projection, never an edit of an accepted ModelCall or
/// a replayable transcript. Keep the inventory itself when listing tools
/// was the last operation. Otherwise omit superseded discovery pairs, even
/// within a mixed batch. Provider IDs are only unique within one batch.
pub(super) fn close(messages: &mut Vec<Value>) {
    let last_action = messages.iter().rposition(|m| {
        m["role"] == "assistant"
            && m.get("source_event_id").is_none()
            && m["tool_calls"].as_array().is_some_and(|calls| {
                calls
                    .iter()
                    .any(|c| c["function"]["name"] != "search_tools")
            })
    });
    let mut omit = HashSet::new();
    let mut index = 0;
    messages.retain_mut(|m| {
        let before_action = last_action.is_some_and(|i| index <= i);
        index += 1;
        if m["role"] == "tool" {
            if m["source"] == "host_context"
                && let Some(text) = m["content"].as_str()
                && let Ok(mut status) = serde_json::from_str::<Value>(text)
                && let Some(fields) = status.as_object_mut()
            {
                fields.remove("discovery");
                m["content"] = json!(status.to_string());
            }
            return !m["tool_call_id"].as_str().is_some_and(|id| omit.remove(id));
        }
        if m["role"] != "assistant" {
            return true;
        }
        omit.clear();
        m.as_object_mut().unwrap().remove("reasoning_content");
        if let Some(calls) = m.get_mut("tool_calls").and_then(Value::as_array_mut) {
            calls.retain(|c| {
                if before_action
                    && c["function"]["name"] == "search_tools"
                    && let Some(id) = c["id"].as_str()
                {
                    omit.insert(id.to_owned());
                    return false;
                }
                true
            });
            if calls.is_empty() {
                return false;
            }
            m["content"] = Value::Null;
        }
        true
    });
}

// An external tool cannot nominate names by returning a lookalike receipt.
pub(super) fn activates(directory: &[Value], id: &str) -> bool {
    matches!(id, "device_apps" | "request_access" | "select_capabilities")
        && directory
            .iter()
            .any(|t| t["source"] == "builtin" && t["id"] == id)
}

// Record names even before the fourth deferred operation switches the Run
// to progressive disclosure. Only a committed host receipt can nominate an
// App without search. The next request still intersects these names with
// its pinned directory, native App eligibility and current target set.
pub(super) fn disclose_activation(previous: &mut Value, active: &Value, id: &str, result: &Value) {
    let (routes, target) = match id {
        "device_apps"
            if result["installed"] == true
                && result["selected"] != false
                && result["refresh"]["revision"].is_number() =>
        {
            (&result["tools"], None)
        }
        "request_access" | "select_capabilities"
            if result["status"] == "active"
                && result["kind"] == "app"
                && result["scope"] == "run"
                && result["revision"].is_number()
                && result["target"].is_string() =>
        {
            (&result["added_routes"], Some(&result["target"]))
        }
        _ => return,
    };
    let names = routes
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["target"].is_string() && target.is_none_or(|wanted| t["target"] == *wanted))
        .filter_map(|t| t["name"].as_str())
        .filter(|name| !name.is_empty() && name.len() <= 64);
    *previous = retain_page(names.map(Value::from), &objects(previous), active);
}

// This list belongs to a single Run. A lookup never mutates the permission scope.
pub(super) fn disclose(
    directory: &[Value],
    previous: &Value,
    active: &Value,
    result: &Value,
) -> Value {
    let added = result["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["available"] == "next_request")
        .filter_map(|item| {
            directory.iter().find(|t| {
                deferred(t)
                    && t["id"]
                        .as_str()
                        .is_some_and(|id| item["name"] == model_name(t, id))
            })
        })
        .map(display_id);
    let mut prior = objects(previous);
    prior.retain(|id| directory.iter().any(|t| deferred(t) && display_id(t) == id));
    retain_page(added.cloned(), &prior, active)
}

pub(super) fn host_schema(directory: &[Value]) -> Value {
    let mut groups = std::collections::BTreeMap::new();
    for t in directory.iter().filter(|t| deferred(t) && !native_app(t)) {
        if let Some(k) = t["toolset"].as_str() {
            groups.insert(k, t["toolset_description"].as_str().unwrap_or_default());
        }
    }
    let mut f = schema();
    let provider = &mut f["function"];
    let mut description = format!(
        "顶层工具。多步任务先用一个组名或 App 名查一次，避免并行改写同一查询。也可按操作名或关键词查。related=true 表示同组相关项，需核对签名。翻页用 next_offset。必填 query，可用 toolset 限定范围。下一轮按已显示的 name 调用，优先保留最近使用的工具。仅当本轮缺少所需签名时再查。可用组 {}",
        json!(groups)
    );
    if directory.iter().any(|t| t["source"] == "oi") {
        description.push_str(" 查询 environment 获取环境目录，也可按 Host 或 target 搜索。");
        if directory.iter().any(native_app) {
            description.push_str(" direct=true 的操作在顶层直接调用同名函数，不要放进 Lua。");
        }
        if directory
            .iter()
            .any(|t| t["source"] == "oi" && t["direct"] != true && !native_app(t))
        {
            description.push_str(" direct=false 的操作才通过已显示的 code_exec 调用。");
        }
    }
    // A single required field is unambiguous to tool decoders which compile
    // anyOf branches as independent grammars and discard sibling properties.
    provider["parameters"]
        .as_object_mut()
        .unwrap()
        .remove("anyOf");
    provider["parameters"]["required"] = json!(["query"]);
    provider["parameters"]["properties"]["query"]["description"] =
        json!("填一个组名、英文关键词或操作名，例如 work、memory 或 read_file。");
    provider["description"] = json!(description);
    provider["parameters"]["properties"]["limit"]["maximum"] = json!(MAX_HOST_RESULTS);
    provider["parameters"]["properties"]["limit"]["default"] = json!(MAX_HOST_RESULTS);
    f
}

// Project only the consumer contract. The connection, transport, settings
// revision and physical directory never belong in the model's environment.
fn workspace_entry(tool: &Value) -> Option<Value> {
    if tool["source"] != "oi" {
        return None;
    }
    let workspace = &tool["binding"]["workspace"];
    let mut entry = json!({
        "host":workspace["host"].as_str()?,
        "workspace_ref":workspace["workspace_ref"].as_str()?,
        "alias":workspace["alias"].as_str()
    });
    if let Some(revision) = workspace["managed_revision"].as_str().filter(|r| {
        !r.is_empty()
            && r.len() <= 128
            && r.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    }) {
        entry["binding_revision"] = json!(revision);
    }
    let policy = &tool["binding"]["managed"]["directory_policy"];
    match (policy["mode"].as_str(), policy["subject_kind"].as_str()) {
        (Some("shared"), _) => entry["scope"] = json!("shared"),
        (Some("per_subject"), Some(kind @ ("session" | "agent" | "user"))) => {
            entry["scope"] = json!(kind);
        }
        _ => {}
    }
    Some(entry)
}

// These workspace actions locate candidates without returning file contents.
// Never classify by a model alias, execute a probe or infer an authorization.
fn discovery_action(tool: &Value) -> bool {
    matches!(
        tool["binding"]["source"]["action"].as_str(),
        Some("directory_info" | "list_directory" | "find_files" | "list_skills")
    )
}

// Budget the RA default plus its workspace section, never user or plugin text.
const DEFAULT_SYSTEM_BYTES: usize = 500;

// Host labels are untrusted display data. Only target, from the authorized
// projection, is a routing key. Never send a connection, path or grant here.
fn environment<'a>(tools: impl IntoIterator<Item = &'a Value>) -> Vec<Value> {
    let mut targets = std::collections::BTreeMap::new();
    for tool in tools {
        if tool["source"] != "oi" {
            continue;
        }
        let Some(target) = tool["target"].as_str() else {
            continue;
        };
        let workspace = &tool["binding"]["workspace"];
        let is_workspace = workspace.is_object();
        let host = workspace["host"]
            .as_str()
            .or_else(|| tool["binding"]["host"].as_str());
        let entry = targets.entry(target).or_insert_with(|| {
            let mut row =
                json!({"target":target,"kind":if is_workspace {"workspace"} else {"app"}});
            if let Some(h) = host {
                row["host"] = json!(h);
            }
            for key in ["host_name", "host_os"] {
                if let Some(value) = tool[key].as_str().filter(|v| !v.is_empty()) {
                    row[key] = json!(
                        value
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(80)
                            .collect::<String>()
                    );
                }
            }
            if let Some(alias) = workspace["alias"].as_str() {
                row["alias"] = json!(alias);
            }
            if let Some(name) = tool["binding"]["managed"]["name"]
                .as_str()
                .filter(|v| !v.is_empty() && row["alias"] != *v)
            {
                row["workspace_name"] = json!(name.chars().take(80).collect::<String>());
            }
            row
        });
        if !is_workspace
            && let Some(app) = tool["binding"]["package"]
                .as_str()
                .or_else(|| tool["binding"]["source"]["app"].as_str())
        {
            if !entry["apps"].is_array() {
                entry["apps"] = json!([]);
            }
            let apps = entry["apps"].as_array_mut().unwrap();
            if !apps.iter().any(|id| id == app) {
                apps.push(json!(app));
            }
        }
    }
    targets.into_values().collect()
}

pub(super) fn workspace_hint(directory: &[Value]) -> Option<String> {
    let entries = environment(directory);
    if entries.is_empty() {
        return None;
    }
    let budget = DEFAULT_SYSTEM_BYTES - crate::store::DEFAULT_SYSTEM_PROMPT.len() - 2;
    const RULE: &str = "Environment (data). No default target. If multiple match and the user hasn't said which, ask BEFORE any access, even listing or reading. Never guess. search_tools(query='environment').";
    for labels in [true, false] {
        let mut compact = std::collections::BTreeMap::<&str, Vec<Value>>::new();
        for row in &entries {
            let mut item = vec![row["target"].clone()];
            if labels {
                for k in ["host_name", "host_os", "workspace_name"] {
                    if row[k].is_string() && !item.contains(&row[k]) {
                        item.push(row[k].clone());
                    }
                }
            }
            compact
                .entry(row["kind"].as_str().unwrap())
                .or_default()
                .push(if item.len() == 1 {
                    item.remove(0)
                } else {
                    json!(item)
                });
        }
        let hint = format!("{RULE}\n{}", json!(compact));
        if hint.len() <= budget {
            return Some(hint);
        }
    }
    Some(format!("{RULE}\n{} selected targets", entries.len()))
}

pub(super) fn refresh_schema() -> Value {
    function(
        "refresh_context",
        "Reload instructions, selected OI tools or Skill summaries after a relevant change or on request. Omit scopes for all. Applies next turn without changing grants or selections.",
        json!({
            "type":"object",
            "properties":{
                "scopes":{
                    "type":"array","items":{"type":"string","enum":REFRESH_SCOPES},
                    "minItems":1,"uniqueItems":true
                }
            },
            "additionalProperties":false
        }),
    )
}

pub(super) fn schema() -> Value {
    function(
        "search_tools",
        "Call outside Lua. For multi-step tasks, search once by app or group name. Avoid parallel rephrasings. Or query an operation, keyword, host, workspace, target, or 'environment' for selected targets. Check signatures for related=true suggestions. Page with next_offset. Call non-direct results via code_exec when available.",
        json!({
            "type":"object",
            "properties":{
                "query":{"type":"string","minLength":1,"maxLength":256},
                "toolset":{"type":"string","minLength":1,"maxLength":512},
                "limit":{"type":"integer","minimum":1,"maximum":MAX_LIMIT,"default":DEFAULT_LIMIT},
                "offset":{"type":"integer","minimum":0}
            },
            "anyOf":[{"required":["query"]},{"required":["toolset"]}],
            "additionalProperties":false
        }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    #[serde(default)]
    query: String,
    #[serde(default)]
    toolset: String,
    #[serde(default = "default_limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

#[cfg(test)]
fn search(directory: &[Value], current: &[Value], args: &Value) -> Result<Value> {
    search_page(directory, current, args, usize::MAX, usize::MAX)
}

pub(super) fn search_page(
    directory: &[Value],
    current: &[Value],
    args: &Value,
    max_bytes: usize,
    wire_budget: usize,
) -> Result<Value> {
    let mut search: Search = serde_json::from_value(args.clone())?;
    let query = search.query.trim().to_lowercase();
    let toolset = search.toolset.trim();
    if query.is_empty() && toolset.is_empty() {
        bail!("search_tools requires query or toolset")
    }
    let progressive = progressive_hosts(directory);
    if progressive && query.is_empty() {
        bail!("search_tools requires query")
    }
    let group = progressive
        && toolset.is_empty()
        && directory.iter().any(|t| {
            deferred(t)
                && t["toolset"]
                    .as_str()
                    .is_some_and(|g| g.to_lowercase() == query)
        });
    let limit = if progressive {
        if args.get("limit").is_none() {
            search.limit = MAX_HOST_RESULTS;
        }
        MAX_HOST_RESULTS
    } else {
        MAX_LIMIT
    };
    if (args.get("query").is_some() && (query.is_empty() || search.query.chars().count() > 256))
        || (args.get("toolset").is_some()
            && (toolset.is_empty() || search.toolset.chars().count() > 512))
        || !(1..=limit).contains(&search.limit)
    {
        bail!("invalid search_tools filters or limit")
    }
    let live: HashMap<_, _> = current
        .iter()
        .filter_map(|tool| Some((tool["id"].as_str()?, tool)))
        .collect();
    let available: Vec<_> = directory
        .iter()
        .filter(|tool| {
            let Some(id) = tool["id"].as_str() else {
                return false;
            };
            let Some(now) = live.get(id) else {
                return false;
            };
            [
                "revision",
                "settings_revision",
                "agent_config_revision",
                "binding",
                "target",
                "model_name",
            ]
            .iter()
            .all(|k| now[*k] == tool[*k])
                && (toolset.is_empty() || tool["toolset"] == toolset)
                && (!group
                    || tool["toolset"]
                        .as_str()
                        .is_some_and(|g| g.to_lowercase() == query))
        })
        .collect();
    let mut hits = Vec::new();
    let mut related = false;
    if query == "environment" {
        hits = environment(available);
    } else {
        let mut counts = HashMap::new();
        for t in directory.iter().filter(|t| t["target"].is_string()) {
            *counts.entry(&t["model_name"]).or_insert(0usize) += 1;
        }
        let groups = routing::groups(available);
        let (ranked, partial) = ranking::rank(&groups, &query, directory);
        related = partial;
        for (family, tool) in ranked {
            let name = &family.name;
            let item = if progressive && native_app(tool) {
                json!({"name":name,"direct":true,"description":family.description(),"available":"next_request"})
            } else if progressive && deferred(tool) {
                json!({"name":name,"toolset":tool["toolset"],"direct":true,
                    "description":tool["description"],"available":"next_request"})
            } else {
                let multiple = counts.get(&tool["model_name"]).copied().unwrap_or(0) > 1;
                let params = family.project_parameters(multiple);
                let mut item = json!({"name":name,"direct":tool["direct"]==true || native_app(tool),"description":family.description(),
                    "parameters":params});
                if tool["source"] != "oi" {
                    item["toolset"] = tool["toolset"].clone();
                } else if family.members.len() == 1
                    && let Some(workspace) = workspace_entry(tool)
                {
                    item["workspace"] = workspace;
                }
                item
            };
            hits.push(item);
        }
    }
    let total = hits.len();
    let candidates = hits.into_iter().skip(search.offset).take(search.limit);
    let page = |items: Vec<Value>, next: usize, direct: bool| {
        let more = next < total;
        let mut result = json!({"items":items,"has_more":more,"next_offset":more.then_some(next)});
        if direct {
            result["direct_call"] = json!(
                "For direct=true, call the exact name as a top-level function on the next request. Never pass it to code_exec, Lua or tools.call."
            );
        }
        if related {
            result["related"] = true.into();
        }
        result
    };
    // Stop at a complete signature, never halfway through a schema. A single
    // oversized item still advances by one and is available in full as a Note.
    let mut items = Vec::new();
    let mut raw = 0;
    let mut wire = 0;
    let mut has_direct = false;
    for item in candidates {
        let next = search.offset + items.len() + 1;
        let direct = has_direct || item["direct"] == true;
        let envelope = page(vec![], next, direct).to_string();
        let text = item.to_string();
        let comma = usize::from(!items.is_empty());
        raw += text.len() + comma;
        wire += Value::String(text).to_string().len() - 2 + comma;
        if !items.is_empty()
            && (raw + envelope.len() > max_bytes
                || wire + Value::String(envelope).to_string().len() > wire_budget)
        {
            break;
        }
        has_direct = direct;
        items.push(item);
    }
    let next = search.offset + items.len();
    Ok(page(items, next, has_direct))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn related_actions_stay_within_a_live_scope_and_preserve_all_routes() {
        let action = |host: &str, operation: &str| {
            let mut t = tool(
                &format!("{host}.music.{operation}"),
                &format!("music_{operation}"),
                false,
            );
            t["host_name"] = json!(host);
            t["target"] = json!(format!("{host}/music"));
            t["toolset"] = json!(format!("{host}.music"));
            t["binding"] = json!({"package":"music"});
            t["description"] = json!(match operation {
                "record" => "录制一段音频",
                "export" => "导出为指定格式",
                _ => "暂停",
            });
            t
        };
        let dir = vec![
            action("desk", "record"),
            action("desk", "export"),
            action("desk", "pause"),
            action("lab", "record"),
        ];
        let find = |live: &[Value], q: &str| search(&dir, live, &json!({"query":q})).unwrap();
        let page = find(&dir, "music desk record export file");
        assert_eq!(page["related"], true);
        let names = |v: &Value| {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(&page),
            ["music_export", "music_record", "music_pause"]
        );
        let params = &page["items"][1]["parameters"];
        assert_eq!(
            params["properties"]["target"]["enum"],
            json!(["desk/music", "lab/music"])
        );
        assert!(
            params["required"]
                .as_array()
                .unwrap()
                .contains(&json!("target"))
        );
        assert_eq!(
            find(&dir, "录制 导出 音频 文件")["items"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        for q in [
            "lab record export",
            "lab/music record export",
            "absent/music record export",
            "music impossible",
            "record record unknown",
            "music missing export",
        ] {
            assert_eq!(find(&dir, q)["items"], json!([]), "{q}");
        }
        let narrowed = search(
            &dir,
            &dir,
            &json!({"query":"record export","toolset":"lab.music"}),
        )
        .unwrap();
        assert_eq!(narrowed["items"], json!([]));
        assert_eq!(find(&dir[..3], "lab record export")["items"], json!([]));
        let mut revoked = dir.clone();
        revoked[0]["revision"] = json!("2");
        assert_eq!(find(&revoked, "record export")["items"], json!([]));
        assert_eq!(
            find(&dir, "music export")["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(find(&dir, "music export").get("related").is_none());
        let page2 = search_page(
            &dir,
            &dir,
            &json!({"query":"music desk record export file","offset":1}),
            1,
            1,
        )
        .unwrap();
        assert_eq!(page2["related"], true);
        assert_eq!(page2["next_offset"], 2);
        assert_eq!(page2["items"][0], page["items"][1]);
    }

    #[test]
    fn related_host_operations_must_share_a_group() {
        let mut dir: Vec<_> = ["reserve", "cancel", "list", "delete"]
            .iter()
            .map(|op| {
                json!({
                    "id":format!("calendar.{op}"), "toolset":"calendar", "deferred":true,
                    "source":"host","direct":true,"description":"Manage reservations"
                })
            })
            .collect();
        dir[3]["toolset"] = json!("private");
        let page = search(&dir, &dir, &json!({"query":"reserve cancel dates"})).unwrap();
        assert_eq!(page["related"], true);
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
        assert!(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| i["available"] == "next_request")
        );
        assert_eq!(
            search(&dir, &dir, &json!({"query":"reserve delete"})).unwrap()["items"],
            json!([])
        );
    }

    #[test]
    fn only_an_unchanged_still_visible_page_is_repeated() {
        let run = json!({"inputs":[{}],"tool_directory_revision":1});
        let result =
            json!({"items":[{"name":"docs_read","available":"next_request"}],"has_more":false});
        let query = |offset: usize| json!({"id":"x","function":{"arguments":json!({"query":"docs","offset":offset}).to_string()}});
        let visible = json!(["docs.read"]);
        let prior = [receipt(&run, &[], &Value::Null, &query(0), &result)];
        let repeated = |r: &Value, ids: &Value, offset, page: &Value| {
            receipt(r, &prior, ids, &query(offset), page)["discovery_repeated"] == true
        };
        assert!(repeated(&run, &visible, 0, &result));
        assert!(!repeated(&run, &visible, 1, &result));
        assert!(!repeated(&run, &json!([]), 0, &result));
        assert!(!repeated(&run, &visible, 0, &json!({"items":[]})));
        for (key, value) in [
            ("inputs", json!([{}, {}])),
            ("tool_directory_revision", json!(2)),
        ] {
            let mut changed = run.clone();
            changed[key] = value;
            assert!(!repeated(&changed, &visible, 0, &result));
        }
    }

    #[test]
    fn close_preserves_mixed_batches_and_handles_reused_provider_ids() {
        let mut messages = vec![
            json!({"role":"user","content":"original"}),
            json!({"role":"assistant","content":"draft","tool_calls":[
                {"id":"a","function":{"name":"search_tools"}},{"id":"b","function":{"name":"read"}}]}),
            json!({"role":"tool","tool_call_id":"b","content":"read receipt"}),
            json!({"role":"tool","tool_call_id":"a","content":"prior inventory"}),
            json!({"role":"assistant","tool_calls":[{"id":"a","function":{"name":"verify"}}]}),
            json!({"role":"tool","tool_call_id":"a","content":"verification"}),
            json!({"role":"assistant","tool_calls":[{"id":"a","function":{"name":"search_tools"}}]}),
            json!({"role":"tool","tool_call_id":"a","content":"requested inventory"}),
        ];
        close(&mut messages);
        assert_eq!(messages.len(), 7);
        assert_eq!(messages[0]["content"], "original");
        assert_eq!(messages[1]["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(messages[1]["tool_calls"][0]["id"], "b");
        assert_eq!(messages[1]["content"], Value::Null);
        assert_eq!(messages[2]["content"], "read receipt");
        assert_eq!(messages[4]["content"], "verification");
        assert_eq!(messages[6]["content"], "requested inventory");
    }

    #[test]
    fn nomination_needs_one_user_input_and_one_exact_authorized_host_id() {
        let dir: Vec<_> = [
            "obsidian.search_notes",
            "notes.read",
            "media.open",
            "work.status",
        ]
        .map(|id| json!({"source":"host","id":id,"direct":true,"deferred":true}))
        .into();
        let input = |text: &str| {
            json!({"type":"one.channel.message_observed","source":"user",
            "content":text,"payload":{"channel":"one","text":text},
            "host_context":{"data":{},"discovery_hint":"obsidian.search_notes"}})
        };
        let event = input("请用 obsidian.search_notes 查询一次。");
        let run = json!({"inputs":[event], "round":0});
        assert_eq!(nomination(&run, &dir), Some(&dir[0]));
        assert!(nomination(&run, &dir[..3]).is_none());
        for invalid in [
            json!({"inputs":[event,event]}),
            json!({"inputs":[event],"round":1}),
            json!({"inputs":[event],"context_branch":{"mode":"inspect"}}),
            json!({"inputs":[input("x.obsidian.search_notes")]}),
            json!({"inputs":[input("obsidian.search_notes_extra")]}),
            json!({"inputs":[input("search_tools obsidian.search_notes")]}),
            json!({"inputs":[input("obsidian.search_notes 或 notes.read")]}),
            json!({"inputs":[input("obsidian_dsearch_unotes")]}),
            json!({"inputs":[input("查看近况")],"transcript":[event]}),
        ] {
            assert!(nomination(&invalid, &dir).is_none(), "{invalid}");
        }
        for (path, value) in [
            ("/source", json!("loom")),
            ("/type", json!("matter.transfer")),
            ("/host_context/discovery_hint", json!("notes.read")),
            ("/payload/text", json!("outer channel message")),
            (
                "/content",
                json!([{"type":"text","text":"obsidian.search_notes"}]),
            ),
        ] {
            let mut altered = event.clone();
            *altered.pointer_mut(path).unwrap() = value;
            assert!(
                nomination(&json!({"inputs":[altered]}), &dir).is_none(),
                "{path}"
            );
        }
        for (key, value) in [
            ("source", json!("oi")),
            ("id", json!("other")),
            ("direct", json!(false)),
        ] {
            let mut altered = dir.clone();
            altered[0][key] = value;
            assert!(nomination(&run, &altered).is_none());
        }
    }

    fn tool(id: &str, name: &str, direct: bool) -> Value {
        json!({"id":id,"source":"oi","model_name":name,"direct":direct,"toolset":"office.docs",
            "description":"Search engineering notes","revision":"1",
            "input_schema":{"type":"object","properties":{"pattern":{"type":"string"}}}})
    }

    #[test]
    fn direct_call_guidance_follows_only_visible_page_and_counts_towards_budget() {
        let dir = vec![
            tool("office.docs.alpha", "docs_alpha", false),
            tool("office.docs.beta", "docs_beta", true),
        ];
        let args = json!({"query":"docs"});
        let full = search(&dir, &dir, &args).unwrap();
        assert_eq!(full["items"][0]["direct"], false);
        assert_eq!(full["items"][1]["direct"], true);
        let hint = full["direct_call"].as_str().unwrap();
        assert!(hint.contains("top-level function") && hint.contains("next request"));
        let budget = full.to_string().len() - 1;
        let first = search_page(&dir, &dir, &args, budget, usize::MAX).unwrap();
        assert_eq!(first["next_offset"], 1);
        assert!(first.get("direct_call").is_none());
        let second = search(&dir, &dir, &json!({"query":"docs","offset":1})).unwrap();
        assert_eq!(second["direct_call"], hint);
    }

    #[test]
    fn paging_keeps_called_signatures_without_promoting_unoffered_names() {
        let mut dir: Vec<_> = (0..24)
            .map(|n| {
                let mut t = tool(&format!("lab.media.op{n}"), &format!("media_op{n}"), false);
                t["target"] = json!("lab/media");
                t["binding"] = json!({"source":{"app":"media"}});
                t
            })
            .collect();
        present_apps(&mut dir, |_| Some(false));
        let page = |start: usize| {
            let items: Vec<_> = (start..start + 8)
                .map(|n| json!({"name":format!("media_op{n}"),"available":"next_request"}))
                .collect();
            json!({"items":items})
        };
        let mut active = Value::Null;
        let first = disclose(&dir, &Value::Null, &active, &page(0));
        let offered = json!(executable_schemas(false, &dir, false, &first));
        let visible = disclose(&dir, &first, &active, &page(8));
        assert_eq!(objects(&visible).len(), MAX_DISCLOSED);
        let call = |n: usize| json!({"function":{"name":format!("media_op{n}")}});
        // A sibling lookup now shows op8. It was not in this request's schemas.
        remember_calls(
            &mut active,
            &visible,
            &dir,
            &offered,
            &[call(7), call(8), call(4), call(7), call(23)],
        );
        assert_eq!(active, json!(["media_op7", "media_op4"]));
        let third = disclose(&dir, &visible, &active, &page(16));
        assert_eq!(objects(&third).len(), MAX_DISCLOSED);
        assert!(dir[16..].iter().all(|t| shown(t, &third, true)));
        assert!(shown(&dir[7], &third, true));
        assert!(shown(&dir[4], &third, true));
        assert!(!shown(&dir[1], &third, true));
        // Selection narrows. A previously used name alone cannot re-add a tool.
        let narrowed = disclose(&dir[5..], &third, &active, &page(8));
        assert!(!objects(&narrowed).contains(&json!("media_op4")));
        assert!(shown(&dir[7], &narrowed, true));
        assert!(!shown(&dir[7], &Value::Null, true));
    }

    #[test]
    fn run_access_nominates_only_confirmed_app_routes_within_the_shared_limit() {
        let id = "request_access";
        let mut receipt = json!({"kind":"app","status":"active","scope":"run","target":"desk/docs",
            "revision":2,"added_routes":[{"name":"other","target":"lab/docs"}]});
        for n in 0..9 {
            receipt["added_routes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name":format!("docs_{n}"),"target":"desk/docs"}));
        }
        assert!(!activates(&[json!({"id":id,"source":"host"})], id));
        assert!(activates(&[json!({"id":id,"source":"builtin"})], id));
        let mut visible = json!(["prior"]);
        for (field, value) in [
            ("status", json!("denied")),
            ("revision", Value::Null),
            ("scope", json!("other")),
            ("kind", json!("workspace")),
        ] {
            let mut invalid = receipt.clone();
            invalid[field] = value;
            disclose_activation(&mut visible, &Value::Null, id, &invalid);
            assert_eq!(visible, json!(["prior"]));
        }
        disclose_activation(&mut visible, &Value::Null, "refresh_context", &receipt);
        assert_eq!(visible, json!(["prior"]));
        for action in [id, "select_capabilities"] {
            disclose_activation(&mut visible, &Value::Null, action, &receipt);
            assert_eq!(
                visible,
                json!([
                    "docs_0", "docs_1", "docs_2", "docs_3", "docs_4", "docs_5", "docs_6", "docs_7",
                    "prior"
                ])
            );
        }
    }

    #[test]
    fn private_target_moves_only_its_whole_function_and_refresh_rechecks_every_route() {
        let mut directory = ["desk", "remote", "single"].map(|host| {
            let name = if host == "single" {
                "calendar_show"
            } else {
                "reports_show"
            };
            let mut t = tool(host, name, false);
            t["target"] = json!(host);
            t["binding"] = json!({"source":{"app":"reports","action":"show"}});
            t
        });
        present_apps(&mut directory, |t| Some(t["target"] != "remote"));
        let direct = |tools: &[Value]| tools.iter().filter(|t| native_app(t)).count();
        assert_eq!(direct(&directory), 2);
        assert!(!native_app(&directory[2]));
        let names = executable_schemas(true, &directory, false, &json!(["reports_show"]));
        let f = names
            .iter()
            .find(|v| v["function"]["name"] == "reports_show")
            .unwrap();
        assert_eq!(
            f["function"]["parameters"]["properties"]["target"]["enum"],
            json!(["desk", "remote"])
        );
        present_apps(&mut directory, |t| {
            (t["target"] != "desk").then_some(t["target"] != "remote")
        });
        assert_eq!(
            direct(&directory),
            0,
            "unresolved binding must not trigger fallback"
        );
        directory.reverse();
        present_apps(&mut directory, |t| Some(t["target"] != "remote"));
        assert_eq!(direct(&directory), 2);
        present_apps(&mut directory, |_| Some(true));
        assert_eq!(
            direct(&directory),
            0,
            "stale presentation survived restored sharing"
        );
    }

    #[test]
    fn installed_apps_without_executor_use_search_and_full_target_resolution() {
        let app = |host: &str, action: &str| {
            let mut t = tool(
                &format!("{host}.reports.{action}"),
                &format!("reports_{action}"),
                false,
            );
            t["target"] = json!(format!("{host}/reports"));
            t["binding"] = json!({"source":{"app":"reports","action":action}});
            t
        };
        let mut directory = vec![
            app("desk", "inspect"),
            app("lab", "inspect"),
            app("desk", "list"),
            app("desk", "update"),
        ];
        let live = directory.clone();
        present_apps(&mut directory, |_| Some(false));
        let names = |schemas: &[Value]| {
            schemas
                .iter()
                .map(|s| s["function"]["name"].clone())
                .collect::<Vec<_>>()
        };
        let initial = executable_schemas(false, &directory, false, &Value::Null);
        assert!(!names(&initial).contains(&json!("code_exec")));
        assert!(!names(&initial).contains(&json!("reports_inspect")));
        let mut installed = Value::Null;
        let receipt = json!({"installed":true,"refresh":{"revision":3},"tools":[
            {"name":"reports_inspect","target":"desk/reports"},
            {"name":"reports_update","target":"desk/reports"},
            {"name":"not_in_session","target":"desk/reports"}]});
        disclose_activation(&mut installed, &Value::Null, "device_apps", &receipt);
        let refreshed = executable_schemas(false, &directory, false, &installed);
        assert!(names(&refreshed).contains(&json!("reports_inspect")));
        assert!(names(&refreshed).contains(&json!("reports_update")));
        assert!(!names(&refreshed).contains(&json!("not_in_session")));
        let mut failed = Value::Null;
        let mut unconfirmed = receipt.clone();
        unconfirmed["selected"] = json!(false);
        disclose_activation(&mut failed, &Value::Null, "device_apps", &unconfirmed);
        assert_eq!(failed, Value::Null);
        let found = search(&directory, &live, &json!({"query":"reports_inspect"})).unwrap();
        assert_eq!(found["items"][0]["available"], "next_request");
        assert!(
            found["direct_call"]
                .as_str()
                .unwrap()
                .contains("direct=true")
        );
        assert!(found["items"][0].get("toolset").is_none());
        let ids = disclose(&directory, &Value::Null, &Value::Null, &found);
        let next = executable_schemas(false, &directory, false, &ids);
        let schema = next
            .iter()
            .find(|v| v["function"]["name"] == "reports_inspect")
            .unwrap();
        assert_eq!(
            schema["function"]["parameters"]["properties"]["target"]["enum"],
            json!(["desk/reports", "lab/reports"])
        );
        assert_eq!(
            schema["function"]["parameters"]["required"],
            json!(["target"])
        );
        let mut args = json!({"target":"lab/reports","pattern":"doc"});
        assert_eq!(
            routing::resolve(&directory, "reports_inspect", &mut args, native_app).unwrap(),
            "lab.reports.inspect"
        );
        assert_eq!(args, json!({"pattern":"doc"}));
        let mut no_target = json!({});
        assert!(
            routing::resolve(&directory, "reports_inspect", &mut no_target, native_app).is_err()
        );
        present_apps(&mut directory, |_| Some(true));
        assert_eq!(directory, live);
        let with_code = executable_schemas(true, &directory, false, &ids);
        assert!(names(&with_code).contains(&json!("code_exec")));
        assert!(!names(&with_code).contains(&json!("reports_inspect")));
    }

    #[test]
    fn plain_app_presentation_excludes_control_execution_and_workspaces() {
        let mut t = tool("office.notes.read", "notes_read", false);
        t["target"] = json!("desk/notes");
        t["binding"] = json!({"source":{"app":"notes"}});
        for (field, val) in [
            ("manager", json!(true)),
            ("host_manager", json!(true)),
            ("workspace", json!({})),
            ("managed", json!({})),
            ("execution", json!({})),
            ("source", json!({"app":"oic"})),
            ("source", json!({"app":"code-mode"})),
        ] {
            let mut restricted = t.clone();
            restricted["binding"][field] = val;
            restricted["native_app"] = json!(true);
            present_apps(std::slice::from_mut(&mut restricted), |_| Some(false));
            assert!(!native_app(&restricted), "{field}");
        }
        present_apps(std::slice::from_mut(&mut t), |_| Some(false));
        let small = executable_schemas(false, std::slice::from_ref(&t), false, &Value::Null);
        assert!(small.iter().any(|s| s["function"]["name"] == "notes_read"));
    }

    #[test]
    fn progressive_search_uses_a_flat_schema_and_accepts_group_queries() {
        let tools =
            vec![json!({"source":"host","id":"example","toolset":"work","deferred":true}); 4];
        let mut tools = tools;
        for (i, t) in tools.iter_mut().enumerate() {
            t["id"] = json!(format!("example.{i}"));
        }
        tools.push(json!({"source":"host","id":"work.name","toolset":"notes","deferred":true}));
        assert!(search(&tools, &tools, &json!({"toolset":"work"})).is_err());
        let f = host_schema(&tools);
        let params = &f["function"]["parameters"];
        assert!(params.get("anyOf").is_none());
        assert_eq!(params["required"], json!(["query"]));
        let reply = search(&tools, &tools, &json!({"query":"work"})).unwrap();
        assert_eq!(reply["items"][0]["name"], "example_0");
        assert_eq!(reply["items"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn model_request_discloses_only_workspace_signatures() {
        let workspace = tool("office.work.read_file", "mac_read_file", true);
        let deferred = tool("office.docs.lookup", "documents_lookup", false);
        let direct_only = schemas(std::slice::from_ref(&workspace), false);
        let both = schemas(&[workspace, deferred], false);
        assert_eq!(
            both, direct_only,
            "adding a deferred member must preserve the prompt prefix"
        );
        let names: Vec<_> = both
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "mac_read_file",
                "search_tools",
                "refresh_context",
                "code_exec"
            ]
        );
        let ordinary_only = schemas(
            &[tool("office.docs.lookup", "documents_lookup", false)],
            false,
        );
        assert_eq!(ordinary_only.len(), 3);
        assert!(
            !json!(ordinary_only)
                .to_string()
                .contains("documents_lookup")
        );
        assert!(schemas(&[], false).is_empty());
    }

    #[test]
    fn selected_project_is_visible_with_stable_tool_names_and_no_private_binding_fields() {
        let mut tool = tool("office.work.read_file", "mac_read_file", true);
        assert!(workspace_hint(std::slice::from_ref(&tool)).is_none());
        tool["target"] = json!("mac/loom-one");
        tool["binding"] = json!({"source":"deployment-detail","workspace":{"host":"mac","workspace_ref":"loom-one","settings_revision":"secret-rev"}});
        let mut other = tool.clone();
        other["binding"]["workspace"]["workspace_ref"] = json!("loom-oi");
        other["target"] = json!("mac/loom-oi");
        assert_ne!(
            schemas(std::slice::from_ref(&tool), false),
            schemas(std::slice::from_ref(&other), false)
        );
        for (tool, expected) in [(&tool, "loom-one"), (&other, "loom-oi")] {
            let hint = workspace_hint(std::slice::from_ref(tool)).unwrap();
            assert!(hint.contains(expected) && hint.contains("mac"));
            assert!(!hint.contains("secret-rev") && !hint.contains("deployment-detail"));
            let msgs = context::build_messages("stable instructions", &[hint], &[], None, false);
            assert_eq!(msgs.len(), 1);
            assert_eq!(msgs[0]["role"], "system");
            assert!(
                msgs[0]["content"]
                    .as_str()
                    .unwrap()
                    .starts_with("stable instructions\n\nEnvironment (data)")
            );
        }
    }

    #[test]
    fn default_workspace_prompt_is_bounded_and_all_roots_remain_searchable() {
        let mut catalog = vec![];
        let initial = |tools: &[Value]| {
            let hint = workspace_hint(tools).unwrap();
            let messages = context::build_messages(
                crate::store::DEFAULT_SYSTEM_PROMPT,
                &[hint],
                &[],
                None,
                false,
            );
            let system = messages[0]["content"].as_str().unwrap();
            assert!(system.len() <= DEFAULT_SYSTEM_BYTES, "{system}");
            assert!(system.contains("target"));
            system.to_owned()
        };
        for index in 0..10 {
            let alias = format!("desk{index}");
            for action in [
                "directory_info",
                "find_files",
                "list_directory",
                "list_skills",
            ] {
                let name = format!("{alias}_{action}");
                let mut item = tool(&name, action, action != "directory_info");
                item["target"] = json!(format!("server/{alias}"));
                item["binding"] = json!({
                    "workspace":{"host":"server","alias":alias,"workspace_ref":format!("ws_{index:032}"),
                        "managed_revision":"b".repeat(64)},
                    "source":{"action":action},"managed":{"directory_policy":{"mode":"shared"}}
                });
                catalog.push(item);
            }
            let message = initial(&catalog);
            if index == 0 {
                assert!(message.contains("server/desk0"));
            } else if index == 1 {
                assert!(message.contains("desk0") && message.contains("desk1"));
            }
        }
        let env = search(
            &catalog,
            &catalog,
            &json!({"query":"environment","offset":9}),
        )
        .unwrap();
        assert_eq!(env["items"][0]["target"], "server/desk9");
        let last = search(&catalog, &catalog, &json!({"query":"workspace desk9"})).unwrap();
        let items = last["items"].as_array().unwrap();
        assert_eq!(items.len(), 4);
        assert!(items.iter().all(|t| {
            t["parameters"]["properties"]["target"]["enum"]
                .as_array()
                .unwrap()
                .len()
                == 10
        }));
    }

    #[test]
    fn workspace_discovery_is_scoped_to_snapshot_and_live_binding() {
        let mut find = tool("office.work.locate", "desk_locate", false);
        find["binding"] = json!({
            "source":{"action":"find_files","app":"unpublished-child"},
            "workspace":{"workspace_ref":"prj-2","host":"lab","alias":"desk",
                "managed_revision":"pub-3","settings_revision":"private-connection"},
            "managed":{"directory_policy":{"mode":"per_subject","subject_kind":"session"},
                "root":"/secret/root","name":"desk"}
        });
        find["target"] = json!("lab/desk");
        let mut list = find.clone();
        list["id"] = json!("office.work.list");
        list["model_name"] = json!("desk_list");
        list["binding"]["source"]["action"] = json!("list_directory");
        list["direct"] = json!(true);
        let mut edit = find.clone();
        edit["id"] = json!("office.work.edit");
        edit["model_name"] = json!("desk_find_files");
        edit["binding"]["source"]["action"] = json!("edit_file");
        let mut unselected = find.clone();
        unselected["id"] = json!("office.other.locate");
        unselected["binding"]["workspace"]["workspace_ref"] = json!("prj-other");
        let directory = vec![edit.clone(), list.clone(), find.clone()];
        let hint = workspace_hint(&directory).unwrap();
        assert_eq!(hint.matches("lab/desk").count(), 1);
        assert!(!hint.contains("prj-2"));
        assert!(!hint.contains("desk_find_files"));
        let first = search(&directory, &directory, &json!({"query":"LAB","limit":1})).unwrap();
        assert_eq!(first["items"][0]["name"], "desk_list");
        assert_eq!(
            first["items"][0]["workspace"],
            json!({
                "workspace_ref":"prj-2","host":"lab","alias":"desk",
                "binding_revision":"pub-3","scope":"session"
            })
        );
        for secret in [
            "unpublished-child",
            "private-connection",
            "/secret/root",
            "private-display-name",
        ] {
            assert!(!hint.contains(secret) && !first.to_string().contains(secret));
        }

        // The Run keeps its prefix. A new search sees neither revoked entries
        // nor a rebound target or a sibling project outside its selection.
        list["binding"]["workspace"]["managed_revision"] = json!("pub-4");
        let live = [find, list, unselected];
        let available = search(&directory, &live, &json!({"query":"prj-2"})).unwrap();
        assert_eq!(available["items"].as_array().unwrap().len(), 1);
        assert_eq!(available["items"][0]["name"], "desk_locate");
        assert_eq!(
            search(&directory, &live, &json!({"query":"prj-other"})).unwrap()["items"],
            json!([])
        );
    }

    #[test]
    fn discovery_pages_follow_signature_bytes_without_skipping_or_splitting() {
        let dir: Vec<_> = (0..18)
            .map(|i| {
                let mut t = tool(
                    &format!("office.docs.op{i:02}"),
                    &format!("docs_op{i:02}"),
                    false,
                );
                t["description"] = json!("查询".repeat(380));
                t
            })
            .collect();
        let mut seen = vec![];
        let mut offset = 0;
        loop {
            let page = search_page(
                &dir,
                &dir,
                &json!({"query":"docs","limit":20,"offset":offset}),
                8192,
                7400,
            )
            .unwrap();
            assert!(page.to_string().len() <= 8192);
            assert!(Value::String(page.to_string()).to_string().len() <= 7400);
            let items = page["items"].as_array().unwrap();
            assert!(!items.is_empty());
            seen.extend(items.iter().map(|item| item["name"].clone()));
            if page["has_more"] == false {
                assert!(page["next_offset"].is_null());
                break;
            }
            offset += items.len();
            assert_eq!(page["next_offset"], offset);
        }
        assert_eq!(
            seen,
            dir.iter()
                .map(|t| t["model_name"].clone())
                .collect::<Vec<_>>()
        );
        let huge = search_page(&dir, &dir, &json!({"query":"docs"}), 1, 1).unwrap();
        assert_eq!(huge["next_offset"], 1);
        assert_eq!(huge["items"][0]["parameters"], dir[0]["input_schema"]);
    }

    #[test]
    fn searches_only_current_snapshot_members_and_paginates_deterministically() {
        let directory = vec![
            tool("office.docs.lookup", "documents_lookup", false),
            tool("office.docs.scan", "documents_scan", false),
            tool("office.docs.revoked", "documents_revoked", false),
            tool("office.docs.changed", "documents_changed", false),
        ];
        let live = vec![
            directory[0].clone(),
            directory[1].clone(),
            tool("office.docs.new_only", "new_only", false),
            {
                let mut changed = directory[3].clone();
                changed["revision"] = json!("2");
                changed
            },
        ];
        let exact = search(&directory, &live, &json!({"query":"documents_lookup"})).unwrap();
        assert!(exact["items"][0].get("id").is_none());
        assert_eq!(exact["items"][0]["name"], "documents_lookup");
        assert_eq!(
            exact["items"][0]["parameters"],
            directory[0]["input_schema"]
        );
        let first = search(
            &directory,
            &live,
            &json!({"query":"ENGINEERING notes","toolset":"office.docs","limit":1}),
        )
        .unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), 1);
        assert_eq!(first["next_offset"], 1);
        let page = search(
            &directory,
            &live,
            &json!({"toolset":"office.docs","offset":1}),
        )
        .unwrap();
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["name"], "documents_scan");
        assert_eq!(page["has_more"], false);
        for args in [
            json!({}),
            json!({"query":"  "}),
            json!({"query":"x","limit":21}),
            json!({"query":"x","unknown":true}),
        ] {
            assert!(search(&directory, &live, &args).is_err());
        }
    }
}
