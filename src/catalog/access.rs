//! Account inventory ≠ permission. Only the server can mint a Run overlay.
use super::*;

pub(super) const NAMES: [&str; 3] = [
    "discover_capabilities",
    "select_capabilities",
    "request_access",
];

const FIXED_SCOPE: &str = "This Session has a fixed selection. Only active actions can run here. Use search_tools for their signatures. Refresh can reload selected bindings but cannot expand the selection.";

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Policy {
    personal_workspace: Option<String>,
    initial_apps: Vec<InitialApp>,
    discover: Vec<Value>,
    discover_connections: BTreeSet<String>,
    require_approval: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InitialApp {
    ois_instance_id: String,
    instance_ref: String,
    app: String,
    channel: String,
    actions: Vec<String>,
}

pub(super) fn policies() -> R<BTreeMap<String, Policy>> {
    let Some(raw) = std::env::var_os("LOOM_AGENT_DEFAULTS_JSON") else {
        return Ok(BTreeMap::new());
    };
    parse_policies(raw.to_str().ok_or("invalid Agent defaults encoding")?)
}

fn parse_policies(raw: &str) -> R<BTreeMap<String, Policy>> {
    let owners: BTreeMap<String, Policy> =
        serde_json::from_str(raw).map_err(|_| "invalid LOOM_AGENT_DEFAULTS_JSON")?;
    for (owner, policy) in &owners {
        if owner.trim().is_empty()
            || policy
                .personal_workspace
                .as_ref()
                .is_some_and(|v| v.trim().is_empty())
        {
            return Err("invalid: empty Agent defaults key".into());
        }
        oi_workspace::validate_choices(&json!(policy.discover))?;
        let mut targets = BTreeSet::new();
        for app in &policy.initial_apps {
            id(&app.ois_instance_id)?;
            id(&app.instance_ref)?;
            id(&app.app)?;
            id(&app.channel)?;
            let mut actions = BTreeSet::new();
            if app.actions.is_empty()
                || !targets.insert((&app.ois_instance_id, &app.instance_ref))
                || app
                    .actions
                    .iter()
                    .any(|v| id(v).is_err() || !actions.insert(v))
            {
                return Err("invalid: duplicate initial app or missing/invalid actions".into());
            }
        }
        for connection in &policy.discover_connections {
            id(connection)?;
            if !policy.require_approval {
                return Err("invalid: discover_connections requires require_approval=true".into());
            }
        }
    }
    Ok(owners)
}

pub(super) fn descriptor(name: &str) -> Value {
    let mut schema = json!({"type":"object","additionalProperties":false,"required":["ref","actions"],
        "properties":{"ref":{"type":"string","minLength":1},"actions":{"type":"array","uniqueItems":true,"minItems":1,"maxItems":16,"items":{"type":"string","minLength":1}}}});
    let description = match name {
        "discover_capabilities" => {
            schema = json!({"type":"object","additionalProperties":false,"properties":{
                "query":{"type":"string","maxLength":160},
                "connection":{"type":"string","minLength":1,"maxLength":160,"description":"Exact connection ID from discovery."},
                "host":{"type":"string","minLength":1,"maxLength":160,"description":"Copy the exact host ID from the host field. Never use host_name or a display label. Omit when the ID is unknown."}}});
            "Discover visible capabilities, actions, targets and approval boundaries. Search by app or action, optionally limited to one connection and host. active = selected, available = select_capabilities, requestable = request_access. A search miss does not mean the target has no other capabilities."
        }
        "select_capabilities" => {
            "Only select actions marked available. Actions marked active are ready to call. Copy ref and action IDs from discover_capabilities. Make a single standalone call to change the current Run selection."
        }
        _ => {
            schema["properties"]["new_file"] = json!({"type":"string","minLength":1,"maxLength":200,"description":"For a new file, supply only its exact filename under the destination root. Request write_file alone, then use mode=create."});
            schema["properties"]["reason"] = json!({"type":"string","minLength":1,"maxLength":420});
            schema["required"] = json!(["ref", "actions", "reason"]);
            "Request the minimum missing actions for this Run. Use the discovered ref and action IDs. Explain the intended operation and destination to the user. Call alone, wait for approval. After approval use the returned target. Respect denial."
        }
    };
    json!({"id":name,"description":description,"input_schema":schema,"direct":true,"source":"builtin","requires_approval":false,"revision":if name == "discover_capabilities" { "4" } else { "1" }})
}

fn contains(choices: &Value, key: &Value, id: &Value) -> bool {
    array(choices).any(|r| {
        r["ref"] == *key
            && r.get("actions")
                .is_none_or(|actions| array(actions).any(|v| v == id))
    })
}

pub(super) fn private_workspace(row: &Value) -> bool {
    row["kind"] == "workspace"
        && row["management"] != true
        && row["directory_policy"]["mode"] == "per_subject"
        && row["directory_policy"]["subject_kind"] == "agent"
}

fn leaf(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 255
        && path.trim() == path
        && !path.ends_with('.')
        && !path.contains(['/', '\\', ':'])
        && !path.chars().any(char::is_control)
}

fn standard(a: &Value) -> bool {
    a["template"]["source"] == "loom"
        && a["template"]["id"] == "standard"
        && array(&a["tools"]).any(|t| t["toolset"] == "loom.daily")
}

fn ordinary_app(binding: &Value) -> bool {
    binding["transport"] == "http"
        && binding["app_instance"].is_string()
        && binding["instance_peer"].is_null()
        && binding["manager"] != true
        && binding["host_manager"] != true
        && ["managed", "workspace", "execution", "device_app"]
            .iter()
            .all(|field| binding[*field].is_null())
        && [&binding["source"]["app"], &binding["package"]]
            .into_iter()
            .all(|v| {
                !matches!(
                    v.as_str(),
                    Some("oic" | "workspace" | "code-mode" | "remote-agent")
                )
            })
}

struct Inventory {
    rows: Vec<Value>,
    // Server-only identity. Descriptions, credentials and tool bindings are never returned.
    identities: BTreeMap<(String, String), Value>,
}

pub(super) struct Visibility {
    pub agent: Value,
    available: Value,
    pub members: Vec<Value>,
    // Connection + instance, with the host for an optional discovery filter.
    // These candidates never enter the authorization inventory.
    pub public_guides: BTreeMap<(String, String), Value>,
}

// Match IDs only. A display name may explain a miss but can never select a
// target. Restrict by connection before looking up hints, and de-duplicate
// multiple applications published by the same host.
fn filter_target(rows: &mut Vec<Value>, args: &Value) -> Option<Value> {
    if let Some(conn) = args.get("connection") {
        rows.retain(|r| r["connection"] == *conn);
    }
    if let Some(host) = args.get("host") {
        if !rows.iter().any(|r| r["host"] == *host) {
            let labels: BTreeSet<_> = rows
                .iter()
                .filter(|r| r["host_name"] == *host)
                .filter_map(|r| Some((r["connection"].as_str()?, r["host"].as_str()?)))
                .collect();
            if labels.len() == 1 {
                let (conn, id) = labels.first().unwrap();
                return Some(
                    json!({"items":[],"status":"no_visible_target","reason":"host_display_name",
                    "retry_with":{"connection":conn,"host":id},
                    "next":"That is a display name. Retry discovery with the exact connection and host IDs in retry_with. No target was selected."}),
                );
            }
            if labels.len() > 1 {
                return Some(
                    json!({"items":[],"status":"no_visible_target","reason":"ambiguous_host_display_name",
                    "next":"Several visible targets share that display name. Distinguish their connection and host IDs before retrying. Do not guess."}),
                );
            }
        }
        rows.retain(|r| r["host"] == *host);
    }
    if rows.is_empty() && (args.get("connection").is_some() || args.get("host").is_some()) {
        return Some(json!({"items":[],"status":"no_visible_target",
            "next":"No actions visible at that target. Verify the exact connection, host and authorization. Do not substitute another target."}));
    }
    None
}

// Summarize only the visibility-filtered inventory. A search miss must
// never enumerate administrative candidates or imply a new grant.
fn visible_scopes(rows: &[Value]) -> Value {
    let items = rows.iter().take(24).map(|row| {
        let actions = array(&row["actions"]).take(16).map(|a|
            json!({"id":a["id"],"status":a["status"],"requires_approval":a["requires_approval"]==true})
        ).collect::<Vec<_>>();
        json!({"connection":row["connection"],"host":row["host"],"target":row["target"],
            "app":row["app"],"ref":row["ref"],"actions":actions,
            "truncated":array(&row["actions"]).count()>16})
    }).collect::<Vec<_>>();
    json!({"items":items,"truncated":rows.len()>24})
}

impl Catalog {
    // Operator policy is external to the Agent. It can only add a review
    // requirement, including on restored Runs and delegated child calls.
    pub(crate) fn review_oi(&self, owner: &str) -> bool {
        self.first_use
            .get(owner)
            .is_some_and(|p| p.require_approval)
    }

    pub(super) fn access_enabled(&self, a: &Value) -> bool {
        (modes::full(a) || standard(a))
            && (self
                .first_use
                .contains_key(a["owner"].as_str().unwrap_or(""))
                || self.all("plugin").is_ok_and(|v| {
                    v.iter()
                        .any(|p| p["enabled"] == true && p["package"] == "internal-tools")
                }))
    }

    fn initial_app(&self, a: &Value, rows: &Value, app: &InitialApp) -> R<Value> {
        let mut selection = None;
        for row in array(rows).filter(|r| {
            r["kind"] == "app"
                && r["management"] == false
                && r["ready"] == true
                && r["instance_ref"] == app.instance_ref
                && r["channel"] == app.channel
                && r["app"] == app.app
        }) {
            let settings = self.get("settings", string(row, "instance")?)?;
            if settings["ois_instance_id"] != app.ois_instance_id
                || settings["workspace_owner"] != a["owner"]
            {
                continue;
            }
            if selection.is_some() {
                return Err("conflict: initial OI application has ambiguous connections".into());
            }
            // Public operation names resolve to the concrete selection member IDs.
            // Never turn a missing member into an unrestricted instance selection.
            let mut ids = Vec::new();
            for name in &app.actions {
                let mut hits = array(&row["actions"]).filter(|op| op["name"] == *name);
                let Some(op) = hits.next() else {
                    return Err(format!("conflict: initial OI action unavailable: {name}"));
                };
                if hits.next().is_some() {
                    return Err(format!("conflict: ambiguous initial OI action: {name}"));
                }
                ids.push(op["id"].clone());
            }
            selection = Some(json!({"ref":row["ref"],"actions":ids}));
        }
        selection.ok_or_else(|| {
            format!(
                "conflict: initial OI application {} not ready, check the connection and retry",
                app.app
            )
        })
    }

    pub(super) fn apply_first_use(&self, a: &mut Value) -> R<()> {
        if modes::full(a)
            || !standard(a)
            || a.get("default_selection").is_some()
            || a.get("allowed_selection").is_some()
        {
            return Ok(());
        }
        let policy = self.first_use.get(string(a, "owner")?);
        let configured = policy.and_then(|p| p.personal_workspace.as_deref());
        let apps = policy
            .map(|p| p.initial_apps.as_slice())
            .unwrap_or_default();
        let workspace = self.workspace_enabled();
        if !workspace && apps.is_empty() {
            return Ok(());
        }
        let rows = self.capability_rows(a, configured.is_some() || !apps.is_empty())?;
        // Looking up an explicitly configured app may require the owner's
        // full inventory. A personal workspace still needs its own admission.
        let workspace_rows = if workspace && configured.is_none() && !apps.is_empty() {
            Some(self.capability_rows(a, false)?)
        } else {
            None
        };
        let mut initial = apps
            .iter()
            .map(|app| self.initial_app(a, &rows, app))
            .collect::<R<Vec<_>>>()?;
        if !initial.is_empty() {
            a["allowed_selection"] = json!(initial);
            a["default_selection"] = json!(initial);
        }
        if !workspace {
            return Ok(());
        }
        if configured.is_some() && initial.is_empty() {
            // A missing or misconfigured personal workspace must not unlock arbitrary
            // shared projects via a site's legacy automatic admission policy.
            a["allowed_selection"] = json!([]);
        }
        let mut candidates = array(workspace_rows.as_ref().unwrap_or(&rows))
            .filter(|r| private_workspace(r) && configured.is_none_or(|key| r["ref"] == key));
        let Some(row) = candidates.next() else {
            return Ok(());
        };
        if candidates.next().is_some() {
            return Ok(());
        }
        let actions: Vec<_> = array(&row["actions"])
            .filter(|t| {
                matches!(
                    t["name"].as_str(),
                    Some(
                        "list_directory"
                            | "find_files"
                            | "search_content"
                            | "read_file"
                            | "write_file"
                            | "edit_file"
                            | "view_image"
                            | "read_skill"
                            | "list_skills"
                    )
                )
            })
            .map(|t| t["id"].clone())
            .collect();
        if actions.is_empty() {
            return Ok(());
        }
        initial.push(json!({"ref":row["ref"],"actions":actions}));
        a["allowed_selection"] = json!(initial);
        a["default_selection"] = json!(initial);
        Ok(())
    }

    pub(crate) fn access_tool(tool: &Value) -> bool {
        tool["source"] == "builtin" && tool["id"].as_str().is_some_and(|id| NAMES.contains(&id))
    }

    pub(crate) fn fixed_access(run: &Value, session: &Value) -> bool {
        session.get("_selection_version").is_some() || run["context_branch"].is_object()
    }

    // A restored ModelCall may still carry the unrestricted first-turn
    // description and host list. Replace it instead of appending a warning.
    pub(super) fn restrict_access(directory: &mut Vec<Value>) {
        directory.retain_mut(|tool| {
            if !Self::access_tool(tool) {
                return true;
            }
            if tool["id"] != "discover_capabilities" {
                return false;
            }
            tool["description"] = json!(format!(
                "Discover selected actions by app, action, connection or host. {FIXED_SCOPE}"
            ));
            true
        });
    }

    pub(super) fn document_members(&self, run: &Value, session: &Value) -> R<Visibility> {
        self.visible_members(run, session, true)
    }

    fn visible_members(&self, run: &Value, session: &Value, for_docs: bool) -> R<Visibility> {
        let owner = string(run, "owner")?;
        let mut a = self.get_agent(owner, false, string(run, "agent_id")?)?;
        let discovery = self.access_enabled(&a);
        if !discovery && !for_docs {
            return Err("forbidden: discovery unavailable".into());
        }
        self.apply_run_access(&mut a, run)?;
        let available = self.allowed_before_install(&a)?;
        let policy = self
            .first_use
            .get(owner)
            .map(|p| json!(p.discover))
            .unwrap_or_else(|| json!([]));
        // Fixed Sessions can inspect only current, selected Run pins. Apply
        // the intersection before building host hints or miss summaries.
        // Without discovery the only instance documentation in scope is the
        // intersection of the current selection and live authorized Run pins.
        let fixed = !discovery || Self::fixed_access(run, session);
        let allow_public_guides = !fixed
            && a["capability_mode"] == "standard"
            && a.get("allowed_selection").is_none()
            && a.get("default_selection").is_none()
            && run["input"].get("host_turn_scope").is_none()
            && self
                .first_use
                .get(owner)
                .is_none_or(|p| p.discover.is_empty() && p.discover_connections.is_empty());
        let mut public_guides = BTreeMap::new();
        let members = if fixed {
            let pins = run["oi_bindings"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let (tools, _) = self.restore_selection(&a, pins, None)?;
            array(&tools)
                .filter(|t| {
                    contains(
                        &session["selection"],
                        &t["capability_ref"],
                        &t["binding"]["member"],
                    )
                })
                .cloned()
                .collect()
        } else {
            self.capability_members(&a, OiScope::AllInstances)?
        };
        let mut visible = Vec::new();
        let mut authenticated = BTreeMap::new();
        for t in members.iter().filter(|t| t["source"] == "oi") {
            let b = &t["binding"];
            let key = &t["capability_ref"];
            let member = &b["member"];
            if b["manager"] == true
                || b["host_manager"] == true
                || b["source"]["app"] == "code-mode"
                || (fixed && !contains(&available, key, member))
            {
                continue;
            }
            // The catalog has already checked the paired account subject. Arbitrary shared
            // projects on the same OIS are never discoverable on that basis alone.
            let enrolled = b["device_app"]["subject"].is_object()
                || b["managed"].get("enrollment_subject").is_some()
                || b["device_app"]["subject"].is_string();
            let listed = array(&policy).any(|p| p["ref"] == *key);
            if !contains(&available, key, member) && !contains(&policy, key, member) {
                // An explicit per-ref rule always wins over broad discovery.
                // Never inherit another connection or another delivery scope.
                if listed {
                    continue;
                }
                if !enrolled {
                    let conn = string(t, "instance")?;
                    if allow_public_guides && ordinary_app(b) {
                        public_guides.insert(
                            (conn.to_owned(), string(b, "instance_ref")?.to_owned()),
                            b["host"].clone(),
                        );
                    }
                    if !self.first_use.get(owner).is_some_and(|p| {
                        p.require_approval && p.discover_connections.contains(conn)
                    }) || !ordinary_app(b)
                    {
                        continue;
                    }
                    let paired = authenticated
                        .entry(conn)
                        .or_insert_with(|| self.paired_discovery(t).unwrap_or(false));
                    if !*paired {
                        continue;
                    }
                }
            }
            visible.push(t.clone());
        }
        Ok(Visibility {
            agent: a,
            available,
            members: visible,
            public_guides,
        })
    }

    fn inventory(&self, run: &Value, session: &Value) -> R<Inventory> {
        let Visibility {
            agent: a,
            available,
            members: visible,
            ..
        } = self.visible_members(run, session, false)?;
        let mut identities = BTreeMap::new();
        for t in &visible {
            let b = &t["binding"];
            let identity = json!([
                t["id"],
                t["revision"],
                t["settings_revision"],
                t["agent_config_revision"],
                t["target"]
            ]);
            identities.insert(
                (
                    string(t, "capability_ref")?.into(),
                    string(b, "member")?.into(),
                ),
                identity,
            );
        }
        let mut rows = Vec::new();
        for row in array(&Self::rows_from_members(&a, true, &visible)?) {
            let mut item = json!({"ref":row["ref"],"connection":row["instance"],"kind":row["kind"],"name":row["name"],"host":row["host"],"host_name":row["host_name"],
                "os":row["host_os"],"target":row["target"],"app":row["app"],"personal":private_workspace(row)});
            let mut actions = vec![];
            for act in array(&row["actions"]) {
                let mut action = act.clone();
                let key = &row["ref"];
                let id = &action["id"];
                let active = identities
                    .get(&(
                        string(row, "ref")?.to_owned(),
                        string(act, "id")?.to_owned(),
                    ))
                    .is_some_and(|v| {
                        array(&run["oi_bindings"]).any(|pin| {
                            pin["id"] == v[0] && pin["revision"] == v[1] && pin["target"] == v[4]
                        })
                    });
                action["status"] = json!(if !contains(&available, key, id) {
                    "requestable"
                } else if active {
                    "active"
                } else {
                    "available"
                });
                actions.push(action);
            }
            item["actions"] = json!(actions);
            rows.push(item);
        }
        Ok(Inventory { rows, identities })
    }

    pub(crate) fn visible_on_host(
        &self,
        run: &Value,
        session: &Value,
        connection: &str,
        host: &str,
    ) -> R<Value> {
        let mut inventory = self.inventory(run, session)?;
        inventory
            .rows
            .retain(|r| r["connection"] == connection && r["host"] == host);
        Ok(visible_scopes(&inventory.rows))
    }

    pub(crate) fn discover_capabilities(
        &self,
        run: &Value,
        session: &Value,
        args: &Value,
    ) -> R<Value> {
        let query = args["query"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let mut inventory = self.inventory(run, session)?;
        let fixed = Self::fixed_access(run, session);
        if let Some(miss) = filter_target(&mut inventory.rows, args) {
            return Ok(miss);
        }
        if inventory.rows.is_empty() {
            return Ok(json!({
                "items":[],
                "status":"no_visible_capabilities",
                "next":if fixed { "No selected action is active in this Session. Ask the user to check the Session selection." } else { "No external action is visible to this Agent. Ask the administrator to verify OIS pairing, publication and usage grants, then refresh the directory. This does not mean no apps are installed. Never ask for a token in chat." }
            }));
        }
        let rows: Vec<_> = inventory
            .rows
            .iter()
            .filter(|r| {
                let text = r.to_string().to_lowercase();
                query.split_whitespace().all(|term| text.contains(term))
            })
            .collect();
        if rows.is_empty() {
            return Ok(json!({"items":[],"status":"no_matching_capability",
                "visible":visible_scopes(&inventory.rows),
                "next":if fixed { "No match among the selected actions. Check visible actions on the intended target. Do not substitute another target." } else { "No exact match. Review the existing capabilities for the intended target. Use discover_capabilities with its app name for the exact actions. Only active actions can run. Available actions need select_capabilities and requestable actions need request_access. Respect per-call approvals and target boundaries." }}));
        }
        Ok(json!({"items":rows}))
    }

    pub(crate) fn describe_hosts(
        &self,
        run: &Value,
        session: &Value,
        directory: &mut Vec<Value>,
        first: bool,
    ) {
        if Self::fixed_access(run, session) {
            Self::restrict_access(directory);
            return;
        }
        if !first {
            return;
        }
        let Some(tool) = directory
            .iter_mut()
            .find(|t| t["source"] == "builtin" && t["id"] == "discover_capabilities")
        else {
            return;
        };
        let Ok(inventory) = self.inventory(run, session) else {
            return;
        };
        let mut hosts = BTreeSet::new();
        for row in inventory.rows {
            let host = row["host_name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or(row["host"].as_str())
                .unwrap_or_default();
            if !host.is_empty() {
                hosts.insert((
                    host.chars().take(64).collect::<String>(),
                    row["os"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(20)
                        .collect::<String>(),
                ));
            }
        }
        if !hosts.is_empty() {
            let count = hosts.len();
            let labels = hosts.into_iter().take(12).collect::<Vec<_>>();
            tool["description"] = json!(format!(
                "{} Discoverable hosts ({count}, display labels/OS only, not host IDs or grants): {}",
                string(tool, "description").unwrap_or(""),
                json!(labels)
            ));
        }
    }

    pub(super) fn apply_run_access(&self, agent: &mut Value, run: &Value) -> R<()> {
        let access = &run["capability_access"];
        if !access.is_object() {
            return Ok(());
        }
        if run["agent_id"] != agent["id"]
            || run["owner"] != agent["owner"]
            || access["run_id"] != run["id"]
            || !run["id"].is_string()
            || access["agent_revision"] != agent["revision"]
            || access["policy"] != self.policy_id(string(agent, "owner")?)
        {
            return Err("forbidden: temporary access expired after scope change".into());
        }
        let mut allowed = self.allowed_before_install(agent)?;
        for choice in array(&access["grants"]) {
            for action in array(&choice["actions"]) {
                install::extend(
                    &mut allowed,
                    string(choice, "ref")?,
                    action.as_str().ok_or("invalid approved action")?,
                )?;
            }
        }
        agent["allowed_selection"] = allowed;
        Ok(())
    }

    fn policy_id(&self, owner: &str) -> String {
        sha(&self
            .first_use
            .get(owner)
            .map(|p| {
                if p.discover_connections.is_empty() {
                    json!(p.discover)
                } else {
                    json!([p.discover, p.discover_connections, p.require_approval])
                }
            })
            .unwrap_or(Value::Null))
    }

    pub(crate) fn effective_session(run: &Value, session: &Value) -> R<Value> {
        let access = &run["capability_access"];
        let mut scoped = session.clone();
        if access.is_object() {
            if session["id"] != run["session_id"]
                || session["agent_id"] != run["agent_id"]
                || access["base"] != session["selection"]
                || access["version"] != session["_selection_version"]
            {
                return Err("forbidden: Session scope changed".into());
            }
            scoped["selection"] = run["selection"].clone();
        } else if modes::full(&run["agent_snapshot"])
            && !Self::fixed_access(run, session)
            && run["selection"].is_array()
            && run["agent_id"] == session["agent_id"]
        {
            // Full mode follows new publications at Run admission. A Session
            // may still store the preceding implicit selection.
            scoped["selection"] = run["selection"].clone();
        }
        Ok(scoped)
    }

    // Run-only grants never get a local executor shortcut. This also applies
    // to the member callback of a Code Mode program.
    pub(crate) fn temporary_member(run: &Value, t: &Value) -> bool {
        t["source"] == "oi"
            && contains(
                &run["capability_access"]["grants"],
                &t["capability_ref"],
                &t["binding"]["member"],
            )
    }

    pub(crate) fn check_access_args(run: &Value, t: &Value, args: &Value) -> R<()> {
        if !Self::temporary_member(run, t) {
            return Ok(());
        }
        let access = &run["capability_access"];
        let instance = string(t, "capability_ref")?;
        let member = string(&t["binding"], "member")?;
        if access["bindings"][instance][member]
            != json!([
                t["id"],
                t["revision"],
                t["settings_revision"],
                t["agent_config_revision"],
                t["target"]
            ])
        {
            return Err("forbidden: approved binding changed".into());
        }
        if let Some(limit) = access["create_only"]
            .get(instance)
            .filter(|_| t["binding"]["source"]["action"] == "write_file")
        {
            let path = string(args, "path")?;
            if args["mode"] != "create"
                || args["create_parents"] == true
                || !leaf(path)
                || limit.as_str().is_some_and(|allowed| path != allowed)
            {
                return Err("forbidden: create only the approved file at the selected workspace root using mode=create".into());
            }
        }
        Ok(())
    }

    pub(crate) fn access_plan(
        &self,
        run: &Value,
        session: &Value,
        call: &Value,
    ) -> R<(Value, Value, Value)> {
        let owner = string(run, "owner")?;
        let mut agent = self.get_agent(owner, false, string(run, "agent_id")?)?;
        if Self::fixed_access(run, session)
            || session["agent_id"] != run["agent_id"]
            || session["id"] != run["session_id"]
            || call["entry"] != "direct"
        {
            return Err("forbidden: call alone in a Session following Agent defaults".into());
        }
        let mut scoped = Self::effective_session(run, session)?;
        if scoped["selection"] != run["selection"] {
            return Err("conflict: Session selection changed".into());
        }
        if !scoped["selection"].is_array() {
            scoped["selection"] = json!([])
        }
        let args = &call["arguments"];
        let key = string(args, "ref")?;
        let inv = self.inventory(run, session)?;
        let row = inv
            .rows
            .iter()
            .find(|r| r["ref"] == key)
            .ok_or("unknown or unavailable capability")?;
        let mut access = run["capability_access"].clone();
        if !access.is_object() {
            access = json!({"run_id":run["id"],"base":session["selection"],"version":session["_selection_version"],"agent_revision":agent["revision"],"policy":self.policy_id(owner),"grants":[]});
        }
        let mut names = vec![];
        let mut identities = vec![];
        let mut already_active = true;
        let mut needs_approval = false;
        let mut create_only = false;
        let new_file = args.get("new_file");
        if new_file.is_some_and(|v| !v.as_str().is_some_and(leaf)) {
            return Err("expected a filename at the workspace root".into());
        }
        for op in array(&args["actions"]) {
            let mut found = array(&row["actions"]).filter(|a| a["id"] == *op || a["name"] == *op);
            let action = found
                .next()
                .ok_or("unavailable action on requested instance")?;
            if found.next().is_some() {
                return Err("ambiguous action; use the exact action ID".into());
            }
            let id = string(action, "id")?;
            already_active &= action["status"] == "active";
            if action["status"] == "requestable" {
                if call["tool_id"] != "request_access" {
                    return Err("forbidden: use request_access for missing permissions".into());
                }
                needs_approval = true;
                if row["kind"] == "workspace" && action["name"] == "write_file" {
                    create_only = true;
                    access["create_only"][key] = new_file.cloned().unwrap_or(json!(true));
                }
                access["bindings"][key][id] =
                    inv.identities[&(key.to_owned(), id.to_owned())].clone();
                install::extend(&mut access["grants"], key, id)?;
            }
            install::extend(&mut scoped["selection"], key, id)?;
            names.push(action["name"].clone());
            identities.push(inv.identities[&(key.to_owned(), id.to_owned())].clone());
        }
        if new_file.is_some() && (!create_only || names.len() != 1) {
            return Err("new_file requires one unapproved workspace write_file action".into());
        }
        if names.is_empty() {
            return Err("choose at least one action".into());
        }
        // Selecting a subset of the current bindings is a read. Do not rewrite
        // a concurrent tool's directory or narrow a whole-app selection.
        if already_active && call["tool_id"] == "select_capabilities" {
            let receipt = json!({"status":"active","scope":"run","unchanged":true,
                "target":row["target"],"kind":row["kind"],"actions":names,
                "next":"Already active. Call the selected action directly."});
            return Ok((Value::Null, Value::Null, receipt));
        }
        if call["batch_size"].as_u64().unwrap_or(1) > 1 {
            return Err("change one capability selection per turn, without other calls".into());
        }
        if needs_approval && string(args, "reason")?.trim().is_empty() {
            return Err("explain the purpose of access".into());
        }
        let review = json!({"scope":"run","host":row["host"],"host_name":row["host_name"],"target":row["target"],"name":row["name"],"ref":key,
            "actions":names,"reason":args["reason"],"create_only":create_only,"new_file":new_file,"needs_admin":needs_approval,"fingerprint":sha(&json!([identities,access,scoped["selection"],call["id"]]))});
        let mut scoped_run = run.clone();
        scoped_run["capability_access"] = access.clone();
        self.apply_run_access(&mut agent, &scoped_run)?;
        let previous = call["directory"].as_array().ok_or("missing directory")?;
        let (mut selection, mut receipt) =
            self.reselect_for_agent(&agent, run, &scoped, previous)?;
        if array(&receipt["blocked"]).next().is_some()
            || array(&receipt["removed_routes"]).next().is_some()
            || identities.iter().any(|v| {
                !array(&selection["oi_bindings"]).any(|pin| {
                    pin["id"] == v[0] && pin["revision"] == v[1] && pin["target"] == v[4]
                })
            })
        {
            return Err("conflict: requested route unavailable, refresh directory".into());
        }
        selection["capability_access"] = access;
        receipt["target"] = row["target"].clone();
        receipt["kind"] = row["kind"].clone();
        receipt["actions"] = json!(names);
        receipt["scope"] = json!("run");
        if create_only {
            receipt["create_only"] = true.into();
            receipt["new_file"] = json!(new_file);
        }
        receipt["status"] = json!("active");
        Ok((review, selection, receipt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_apps_require_unique_pinned_actions() {
        let mut app = json!({"ois_instance_id":"ois_1","instance_ref":"inst-1","channel":"desk","app":"docs","actions":["read"]});
        let ok =
            |apps: Value| parse_policies(&json!({"qa":{"initial_apps":apps}}).to_string()).is_ok();
        assert!(ok(json!([app])));
        assert!(!ok(json!([app, app])));
        for actions in [
            json!([]),
            json!(["*"]),
            json!(["read", "read"]),
            json!([""]),
        ] {
            app["actions"] = actions;
            assert!(!ok(json!([app])));
        }
    }

    #[test]
    fn discovery_is_opt_in_per_connection_and_requires_review() {
        let plain = parse_policies(r#"{"qa":{}}"#).unwrap();
        assert!(plain["qa"].discover_connections.is_empty());
        assert!(!plain["qa"].require_approval);
        for bad in [
            json!({"discover_connections":["office"]}),
            json!({"discover_connections":["office"],"require_approval":false}),
            json!({"discover_connections":["*"],"require_approval":true}),
            json!({"discover_connections":[""],"require_approval":true}),
            json!({"discover_connections":["a","b/c"],"require_approval":true}),
        ] {
            assert!(parse_policies(&json!({"qa":bad}).to_string()).is_err());
        }
        let valid =
            parse_policies(r#"{"qa":{"discover_connections":["office"],"require_approval":true}}"#)
                .unwrap();
        assert!(valid["qa"].discover_connections.contains("office"));
    }

    #[test]
    fn host_label_only_yields_a_hint_inside_the_exact_connection() {
        let rows = vec![
            json!({"connection":"first","host":"ops","host_name":"Office","app":"one"}),
            json!({"connection":"first","host":"ops","host_name":"Office","app":"two"}),
            json!({"connection":"second","host":"other","host_name":"Office"}),
        ];
        let miss = |args| filter_target(&mut rows.clone(), &args).unwrap();
        let unique = miss(json!({"host":"Office","connection":"first"}));
        assert_eq!(unique["status"], "no_visible_target");
        assert_eq!(unique["items"], json!([]));
        assert_eq!(
            unique["retry_with"],
            json!({"host":"ops","connection":"first"})
        );
        assert!(!unique.to_string().contains("other"));
        let many = miss(json!({"host":"Office"}));
        assert_eq!(many["reason"], "ambiguous_host_display_name");
        assert!(many.get("retry_with").is_none());
        for args in [
            json!({"host":"Office","connection":"third"}),
            json!({"host":"office","connection":"first"}),
            json!({"host":"Off"}),
        ] {
            assert!(miss(args).get("reason").is_none());
        }
        let mut exact = rows;
        exact.push(json!({"connection":"third","host":"Office","host_name":"other"}));
        assert!(filter_target(&mut exact, &json!({"host":"Office"})).is_none());
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0]["connection"], "third");
    }

    #[test]
    fn ordinary_discovery_excludes_managers_workspaces_and_scoped_peers() {
        let ordinary = json!({"transport":"http","app_instance":"docs","source":{"app":"docs"}});
        assert!(ordinary_app(&ordinary));
        for change in [
            json!({"workspace":{}}),
            json!({"managed":{}}),
            json!({"host_manager":true}),
            json!({"manager":true}),
            json!({"instance_peer":"another"}),
            json!({"execution":{}}),
            json!({"source":{"app":"oic"}}),
            json!({"package":"code-mode"}),
            json!({"package":"workspace"}),
            json!({"device_app":{}}),
        ] {
            let mut candidate = ordinary.clone();
            merge(&mut candidate, &change);
            assert!(!ordinary_app(&candidate));
        }
    }
}
