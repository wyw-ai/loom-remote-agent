//! Account inventory ≠ permission. Only the server can mint a Run overlay.
use super::*;

pub(super) const NAMES: [&str; 2] = ["remote_agent.inspect", "remote_agent.access"];

const FIXED_SCOPE: &str = "This Session has a fixed selection of external actions. Only selected external actions can run here. Use search_tools for their signatures. Refresh can reload selected bindings but cannot expand the selection.";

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
            json!({"id":a["id"],"status":a["status"],"active":a["active"],"requires_approval":a["requires_approval"]==true})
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
        !includes(&a["basic_tools_disabled"], "remote_agent.inspect")
            && self
                .builtin_limits
                .get(a["owner"].as_str().unwrap_or(""))
                .is_none_or(|l| l.contains("remote_agent.inspect"))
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

    pub(crate) fn access_description() -> String {
        builtin("remote_agent.access")["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }
    pub(crate) fn access_tool(tool: &Value) -> bool {
        tool["source"] == "builtin" && tool["id"].as_str().is_some_and(|id| NAMES.contains(&id))
    }

    pub(crate) fn fixed_access(run: &Value, session: &Value) -> bool {
        session.get("_selection_version").is_some() || run["context_branch"].is_object()
    }

    // A restored ModelCall may still carry the unrestricted first-turn
    // description and host list. Replace it instead of appending a warning.
    pub(super) fn restrict_access(directory: &mut [Value]) {
        for tool in directory.iter_mut().filter(|t| Self::access_tool(t)) {
            let help = if tool["id"] == "remote_agent.inspect" {
                "Use resource=capability, view=discover for selected external actions, view=access for builtin and admin permissions."
            } else {
                "Call alone for builtin or admin tools only. Use inspect(resource=capability, view=access) for exact IDs. For ask use operation=acquire, ref, actions=[one tool], reason. Respect ban and do not repeat a declined request."
            };
            tool["description"] = json!(format!("{help} {FIXED_SCOPE}"));
        }
    }

    pub(crate) fn local_access(item: &Value) -> bool {
        matches!(item["ref"].as_str(), Some("admin" | "builtin"))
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
        let mut peer_selections = None;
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
                    // An ordinary tool explicitly connected by a sibling is
                    // discoverable for this owner. Neither the sibling's
                    // permission nor any workspace or manager is copied.
                    if ordinary_app(b) {
                        if peer_selections.is_none() {
                            peer_selections = Some(self.peer_selections(owner, string(&a, "id")?)?);
                        }
                        if contains(peer_selections.as_ref().unwrap(), key, member) {
                            visible.push(t.clone());
                            continue;
                        }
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
        let states = self.tool_overrides(&a)?;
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
                let id = &act["id"];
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
                let default = if contains(&available, key, id) {
                    "allow"
                } else {
                    "ask"
                };
                let status = states
                    .get(&(
                        string(row, "ref")?.to_owned(),
                        string(act, "id")?.to_owned(),
                    ))
                    .map(String::as_str)
                    .unwrap_or(default);
                action["status"] = json!(status);
                action["active"] = json!(active && status == "allow");
                actions.push(action);
            }
            item["actions"] = json!(actions);
            rows.push(item);
        }
        Ok(Inventory { rows, identities })
    }

    pub(super) fn tool_inventory(&self, run: &Value, session: &Value) -> R<Vec<Value>> {
        Ok(self.inventory(run, session)?.rows)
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
                // Inspect only identifiers, not arbitrary words in JSON schemas.
                let text = format!(
                    "{} {} {} {} {} {} {} {}",
                    r["app"],
                    r["name"],
                    r["kind"],
                    r["host"],
                    r["target"],
                    r["host_name"],
                    r["os"],
                    array(&r["actions"])
                        .map(|a| format!("{} {} {}", a["id"], a["name"], a["model_name"]))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
                .to_lowercase();
                query.split_whitespace().all(|term| text.contains(term))
            })
            .collect();
        if rows.is_empty() {
            return Ok(json!({"items":[],"status":"no_matching_capability",
                "visible":visible_scopes(&inventory.rows),
                "next":if fixed { "No match among the selected actions. Check visible actions on the intended target. Do not substitute another target." } else { "No exact match. Review the existing capabilities for the intended target. Use remote_agent_inspect with resource=capability and view=discover with its app name for the exact actions. Only active actions can run. Use remote_agent_access to activate allow tools or request ask tools. Never request ban tools. Respect per-call approvals and target boundaries." }}));
        }
        let mut result = json!({"items":rows});
        if !fixed
            && rows
                .iter()
                .any(|r| array(&r["actions"]).any(|a| a["status"] == "ask"))
        {
            result["next"] = json!(
                "For ask use remote_agent_access(operation=acquire, ref, actions, reason) with one exact action ID. If pending, ask in plain language. Respect refusals and never request a ban."
            );
        }
        Ok(result)
    }

    pub(crate) fn describe_hosts(
        &self,
        run: &Value,
        session: &Value,
        directory: &mut Vec<Value>,
        first: bool,
    ) {
        if Self::fixed_access(run, session) {
            if run["context_branch"].is_object() {
                directory.retain(|t| t["id"] != "remote_agent.access");
            }
            Self::restrict_access(directory);
            return;
        }
        if !first {
            return;
        }
        let Some(tool) = directory
            .iter_mut()
            .find(|t| t["source"] == "builtin" && t["id"] == "remote_agent.inspect")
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
            return Err("forbidden: mounted tools changed; refresh the selection".into());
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

    // On-demand routes never get a local executor shortcut. This also applies
    // to the member callback of a Code Mode program.
    pub(crate) fn mounted_member(run: &Value, t: &Value) -> bool {
        t["source"] == "oi"
            && contains(
                &run["capability_access"]["grants"],
                &t["capability_ref"],
                &t["binding"]["member"],
            )
    }

    pub(crate) fn check_access_binding(run: &Value, t: &Value) -> R<()> {
        if Self::mounted_member(run, t)
            && run["capability_access"]["bindings"][string(t, "capability_ref")?]
                [string(&t["binding"], "member")?]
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
        let mut members = vec![];
        let mut already_active = true;
        let mut needs_approval = false;
        for op in array(&args["actions"]) {
            let mut found = array(&row["actions"])
                .filter(|a| a["id"] == *op || a["name"] == *op || a["model_name"] == *op);
            let action = found
                .next()
                .ok_or("unavailable action on requested instance")?;
            if found.next().is_some() {
                return Err("ambiguous action; use the exact action ID".into());
            }
            let id = string(action, "id")?;
            if action["status"] == "ban" {
                return Err(
                    "tool banned by the user. Do not request it or offer a substitute.".into(),
                );
            }
            already_active &= action["active"] == true;
            if members.contains(&id) {
                return Err("duplicate action on the same instance".into());
            }
            members.push(id);
            needs_approval |= action["status"] == "ask";
            if action["active"] != true {
                access["bindings"][key][id] =
                    inv.identities[&(key.to_owned(), id.to_owned())].clone();
                install::extend(&mut access["grants"], key, id)?;
            }
            install::extend(&mut scoped["selection"], key, id)?;
            names.push(action["name"].clone());
            identities.push(inv.identities[&(key.to_owned(), id.to_owned())].clone());
        }
        if names.is_empty() {
            return Err("choose at least one action".into());
        }
        // Selecting a subset of the current bindings is a read. Do not rewrite
        // a concurrent tool's directory or narrow a whole-app selection.
        if already_active {
            let receipt = json!({"status":"allow","active":true,"unchanged":true,
                "target":row["target"],"kind":row["kind"],"actions":names,
                "next":"Already active. Call the selected action directly."});
            return Ok((Value::Null, Value::Null, receipt));
        }
        if needs_approval && names.len() != 1 {
            return Err("request one tool at a time".into());
        }
        if call["batch_size"].as_u64().unwrap_or(1) > 1 {
            return Err("change one capability selection per turn, without other calls".into());
        }
        if needs_approval && args["reason"].as_str().is_none_or(|v| v.trim().is_empty()) {
            return Err("explain the purpose of access".into());
        }
        let review = json!({"app":row["app"],"connection":row["connection"],"identity":identities,"members":members,"host":row["host"],"host_name":row["host_name"],"target":row["target"],"name":row["name"],"ref":key,
            "actions":names,"reason":args["reason"],"needs_admin":needs_approval,"fingerprint":sha(&json!([identities,access,scoped["selection"],call["id"]]))});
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
        receipt["status"] = json!("allow");
        receipt["active"] = json!(true);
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
