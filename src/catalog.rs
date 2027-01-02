//! Versioned HOME resources, agent templates and dispatch-time tool authorization.
#[cfg(test)]
mod agent_selection_tests;
pub(crate) const OI_VERSION: &str = "2.0.0";
mod access;
mod agent_tools;
mod bundled;
mod device_apps;
pub(crate) mod host_tools;
mod management;
mod matter_routing;
mod modes;
mod permissions;
pub(crate) use management::{receipt as change_receipt, redact};
pub(crate) use matter_routing::matter_route;
mod install;
pub(crate) mod lua;
mod mcp;
mod oi;
pub(crate) mod oi_docs;
pub(crate) mod oi_events;
pub(crate) mod oi_http;
mod oi_reply;
mod oi_workspace;
pub(crate) use oi_workspace::workspace_subject;
mod remote;
mod resources;
mod retirement;
mod run_selection;
mod store;
mod workbench;
mod workspace_manager;
use oi_workspace::{ManagedAccess, OiScope};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use store::{err, id, safe, sha};
pub type R<T> = Result<T, String>;
type ToolDefinitions = BTreeMap<String, Value>;
type Toolsets = BTreeMap<String, Vec<String>>;

struct AuthorizedMembers {
    tools: ToolDefinitions,
    sets: Toolsets,
    automatic: BTreeSet<String>,
}

#[derive(Clone, Copy)]
pub struct ToolScope<'a> {
    pub owner: &'a str,
    pub agent: &'a str,
    pub directory: &'a Value,
}
pub use lua::evaluate_dispatch_rule;
pub(crate) use oi_workspace::selectors;
#[derive(Clone)]
pub struct Catalog {
    home: Arc<PathBuf>,
    models: Arc<RwLock<BTreeSet<String>>>,
    pub(crate) chat: Option<Arc<crate::chat::Gateway>>,
    host_tools: Arc<host_tools::HostTools>,
    first_use: Arc<BTreeMap<String, access::Policy>>,
    builtin_limits: Arc<BTreeMap<String, BTreeSet<String>>>,
    http: reqwest::Client,
    pub(crate) oi_http: reqwest::Client,
}

fn string<'a>(v: &'a Value, k: &str) -> R<&'a str> {
    v[k].as_str().ok_or_else(|| format!("invalid: missing {k}"))
}
fn array(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn merge(v: &mut Value, patch: &Value) {
    if let (Some(dst), Some(src)) = (v.as_object_mut(), patch.as_object()) {
        for (k, b) in src {
            dst.insert(k.clone(), b.clone());
        }
    }
}
fn includes(v: &Value, t: &str) -> bool {
    array(v).any(|x| x == t)
}
fn schema(s: &Value, v: &Value) -> R<()> {
    let validator = jsonschema::validator_for(s).map_err(|e| format!("invalid: schema: {e}"))?;
    validator.validate(v).map_err(|e| format!("invalid: {e}"))
}
const DAILY: &[&str] = &[
    "send_direct_message",
    "sessions.history",
    "events.search",
    "write_note",
    "search_notes",
    "read_note",
    "ask_user",
];
const AUTHOR: &[&str] = &[
    "harness.inspect",
    "harness.docs",
    "plugins.get",
    "plugins.install",
    "plugins.set_enabled",
];
const SETTINGS: &[&str] = &["settings.get", "settings.update"];
fn builtin_limits() -> R<BTreeMap<String, BTreeSet<String>>> {
    let Some(raw) = std::env::var_os("LOOM_ALLOWED_BUILTINS_JSON") else {
        return Ok(BTreeMap::new());
    };
    let limits: BTreeMap<String, BTreeSet<String>> = serde_json::from_str(
        raw.to_str()
            .ok_or("invalid: LOOM_ALLOWED_BUILTINS_JSON encoding")?,
    )
    .map_err(|_| "invalid: LOOM_ALLOWED_BUILTINS_JSON must map owners to builtin tool IDs")?;
    for (owner, names) in &limits {
        if owner.trim().is_empty()
            || names.iter().any(|id| {
                id != "set_wakeup"
                    && id != device_apps::NAME
                    && id != oi_docs::NAME
                    && !access::NAMES.contains(&id.as_str())
                    && ![
                        DAILY,
                        AUTHOR,
                        agent_tools::NAMES,
                        SETTINGS,
                        crate::store::matter::NAMES,
                    ]
                    .iter()
                    .any(|set| set.contains(&id.as_str()))
            })
        {
            return Err("invalid: unknown owner or builtin in LOOM_ALLOWED_BUILTINS_JSON".into());
        }
    }
    Ok(limits)
}
fn builtin(name: &str) -> Value {
    if name == "send_direct_message" {
        return json!({
            "id":name, "source":"builtin","direct":true,"requires_approval":false,"revision":"1",
            "description":"Send a private RA message to your own human owner. Choose this for direct replies or proactive contact. It never posts to a group. For other audiences choose the appropriate channel tool. A Run's final text is not a message. Avoid repeating sent content.",
            "input_schema":{"type":"object","required":["to","content"],"additionalProperties":false,
                "properties":{
                    "to":{"type":"string","enum":["owner"],"description":"Your RA owner, even when the current sender is someone else."},
                    "content":{"type":"string","minLength":1,"maxLength":131072},
                    "reply_to":{"type":"string","minLength":1,"description":"Optional visible quote. Only a message_id from this RA direct chat."},
                    "end_turn":{"type":"boolean","description":"True when this successful send finishes your turn. Does not mark work complete or override an active goal."}
                }}
        });
    }
    if crate::store::matter::NAMES.contains(&name) {
        return crate::store::matter::descriptor(name);
    }
    if name == "set_wakeup" {
        return json!({
            "id":name,"source":"builtin","direct":true,"requires_approval":false,"revision":"1",
            "description":"Schedule a one-time reminder in this Session. Use an absolute RFC 3339 timestamp with timezone. Keep the same key and supply the current expected_revision to reschedule or cancel (at=null). Check the returned state before making a promise.",
            "input_schema":crate::store::Store::wakeup_schema()
        });
    }
    if agent_tools::NAMES.contains(&name) {
        return agent_tools::descriptor(name, false);
    }
    if name == "ask_user" {
        return json!({"id":name,"description":"Pause the task for a reply only when required information is missing and only the user can supply it.","input_schema":{"type":"object","properties":{"question":{"type":"string","minLength":1}},"required":["question"],"additionalProperties":false},"direct":true,"source":"builtin","requires_approval":false,"revision":"1"});
    }
    if name == "read_note" {
        return json!({
            "id":name, "source":"builtin", "direct":false, "requires_approval":false, "revision":"2",
            "description":"Copy note_ref exactly. Default: body string (100 lines, 8 KiB). For large JSON prefer grep: literal matches[].snippet, not body. Continue with only note_ref and cursor=next_cursor. Use full=true alone or end_line with optional start_line. If over_budget, body is null: page or grep.",
            "input_schema":{"type":"object","required":["note_ref"],"additionalProperties":false,
                "properties":{
                    "note_ref":{"type":"string"},
                    "start_line":{"type":"integer","minimum":1},
                    "end_line":{"type":"integer","minimum":1},
                    "limit":{"type":"integer","minimum":1,"description":"Maximum lines or grep matches in a page."},
                    "grep":{"type":"string","minLength":1},
                    "cursor":{"type":"string","minLength":1},
                    "full":{"type":"boolean","description":"Use alone with note_ref. Omit for limit, grep, ranges or cursor."}
                }}
        });
    }
    let keys: &[(&str, &str)] = match name {
        "write_note" => &[("description", "string"), ("body", "string")],
        "search_notes" => &[
            ("keyword", "string"),
            ("cursor", "string"),
            ("limit", "integer"),
        ],
        "events.search" => &[("scope", "string")],
        "plugins.get" | "harness.docs" => &[("id", "string"), ("version", "string")],
        "plugins.install" => &[
            ("id", "string"),
            ("version", "string"),
            ("manifest", "object"),
            ("code", "string"),
        ],
        "plugins.set_enabled" => &[
            ("id", "string"),
            ("package", "string"),
            ("version", "string"),
            ("enabled", "boolean"),
        ],
        "settings.get" => &[("id", "string")],
        "settings.update" => &[("id", "string"), ("settings", "object")],
        _ => &[],
    };
    let props: serde_json::Map<_, _> = keys
        .iter()
        .map(|(k, t)| (k.to_string(), json!({"type":t})))
        .collect();
    let description = match name {
        "sessions.history" => "Recover earlier messages missing from the current session context.",
        "events.search" => {
            "List events delivered to this agent's inbox. Requires scope='current_agent_inbox'."
        }
        "write_note" => "Save a session Note for later reference. Provide description and body.",
        "search_notes" => {
            "Find session Note references by description. keyword matches literal, case-sensitive text."
        }
        _ => name,
    };
    json!({"id":name,"description":description,"input_schema":{"type":"object","properties":props},"direct":false,"source":"builtin","requires_approval":false,"revision":"1"})
}
impl Catalog {
    pub fn open(home: impl AsRef<Path>) -> R<Self> {
        fs::create_dir_all(home.as_ref()).map_err(err)?;
        let home = home.as_ref().canonicalize().map_err(err)?;
        for dir in [
            "state",
            "agents",
            "tools",
            "packages",
            "plugins",
            "dispatches",
            "artifacts",
        ] {
            fs::create_dir_all(safe(&home, Path::new(dir))?).map_err(err)?;
        }
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(err)?;
        // A deployment CA belongs only to the OIS client. Never extend trust
        // for model providers, MCP servers or unrelated user-configured HTTP.
        let oi_http = if let Some(path) = std::env::var_os("LOOM_OI_CA_FILE") {
            let bytes = fs::read(path).map_err(err)?;
            let cert = reqwest::Certificate::from_pem(&bytes).map_err(err)?;
            reqwest::Client::builder()
                .add_root_certificate(cert)
                .timeout(std::time::Duration::from_secs(90))
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(err)?
        } else {
            http.clone()
        };
        let catalog = Self {
            chat: crate::chat::Gateway::load().map_err(err)?.map(Arc::new),
            host_tools: Arc::new(host_tools::HostTools::load(&home)?),
            home: Arc::new(home),
            first_use: Arc::new(access::policies()?),
            builtin_limits: Arc::new(builtin_limits()?),
            models: Default::default(),
            http,
            oi_http,
        };
        catalog.initialize()?;
        catalog.migrate_capability_modes()?;
        if crate::database::shared() {
            // A separate transaction holds only this bootstrap row while the
            // catalog performs its own versioned commits. Crash releases the lock.
            let db = catalog.db()?;
            let tx = db.unchecked_transaction().map_err(err)?;
            tx.execute_batch("SET TRANSACTION ISOLATION LEVEL READ COMMITTED; SELECT pg_advisory_xact_lock(hashtextextended(current_schema()::text,1))").map_err(err)?;
            let ready: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM deployment_init WHERE step='catalog' AND done=1)",
                    [],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if !ready {
                catalog.seed_official()?;
                catalog.reload()?;
                tx.execute("INSERT INTO deployment_init(step,done) VALUES('catalog',1) ON CONFLICT DO NOTHING",[]).map_err(err)?;
            }
            tx.commit().map_err(err)?;
        } else {
            catalog.seed_official()?;
            catalog.reload()?;
        }
        Ok(catalog)
    }
    pub fn templates_for(&self, owner: &str, admin: bool) -> R<Value> {
        let mut result = vec![];
        result.push(json!({"id":"standard","source":"loom","version":"1","spec":{"name":"standard","tools":modes::standard_tools()}}));
        for inst in self.all("plugin")? {
            let visible = admin
                || !inst["allowed_owners"].is_array()
                || includes(&inst["allowed_owners"], owner)
                || inst["owner"] == owner;
            if inst["enabled"] == true && visible {
                let package = self.package_for(&inst)?;
                for t in array(&package["templates"]) {
                    let mut t = t.clone();
                    t["source"] = inst["id"].clone();
                    t["version"] = inst["version"].clone();
                    result.push(t)
                }
            }
        }
        Ok(json!(result))
    }
    pub(crate) fn chat_gateway(&self, owner: &str) -> Option<&crate::chat::Gateway> {
        let gateway = self.chat.as_deref()?;
        if !gateway.owners.iter().any(|o| o == owner) {
            return None;
        }
        let p = self.get("plugin", "chat").ok()?;
        (p["enabled"] == true
            && p["package"] == "chat"
            && self
                .package_for(&p)
                .is_ok_and(|pkg| bundled::is_official(&pkg)))
        .then_some(gateway)
    }
    pub fn list_agents(&self, owner: &str, admin: bool) -> R<Value> {
        Ok(json!(
            self.all("agent")?
                .into_iter()
                .filter(|x| admin || x["owner"] == owner)
                .map(management::normalized)
                .collect::<R<Vec<_>>>()?
        ))
    }
    pub fn get_agent(&self, owner: &str, admin: bool, key: &str) -> R<Value> {
        let a = self.get("agent", id(key)?)?;
        if !admin && a["owner"] != owner {
            return Err("not found: agent".into());
        }
        management::normalized(a)
    }
    pub fn create_agent(&self, owner: &str, admin: bool, request: Value) -> R<Value> {
        let agent = self.prepare_agent(owner, admin, request)?;
        let key = string(&agent, "id")?.to_owned();
        self.save_agent(&key, agent, Some(""), owner, false)
    }
    pub(crate) fn prepare_agent(&self, owner: &str, admin: bool, request: Value) -> R<Value> {
        let key = id(string(&request, "id")?)?;
        let t = request
            .get("template")
            .or(request.get("template_id"))
            .cloned()
            .unwrap_or(json!("standard"));
        let name = t.as_str().or(t["id"].as_str()).ok_or("invalid: template")?;
        let options = self.templates_for(owner, admin)?;
        let mut matching = array(&options).filter(|x| {
            x["id"] == name
                && t.get("source").is_none_or(|s| x["source"] == *s)
                && t.get("version").is_none_or(|v| x["version"] == *v)
        });
        let template = matching.next().ok_or("not found: template")?;
        if matching.next().is_some() {
            return Err("invalid: ambiguous template source".into());
        }
        let mut agent = template["spec"].clone();
        // Neither a third-party template nor a nested spec can grant a management mode.
        let mode = modes::requested_mode(
            &request,
            admin,
            name == "standard" && template["source"] == "loom",
        )?;
        agent["self_management"] = modes::default_edit_policy(mode);
        let mut supplied = request.clone();
        if let Some(m) = supplied.as_object_mut() {
            for k in [
                "id",
                "template",
                "template_id",
                "spec",
                "owner",
                "grants",
                "revision",
                "expected_revision",
            ] {
                m.remove(k);
            }
        }
        if !admin
            && (request.get("basic_tools_disabled").is_some()
                || request["spec"].get("basic_tools_disabled").is_some()
                || request.get("allowed_selection").is_some()
                || request["spec"].get("allowed_selection").is_some())
        {
            return Err("forbidden: agent grants".into());
        }
        management::owner_patch(&mut agent, &mut supplied)?;
        merge(&mut agent, &supplied);
        if let Some(v) = request.get("spec") {
            let mut v = v.clone();
            management::owner_patch(&mut agent, &mut v)?;
            merge(&mut agent, &v)
        }
        agent["capability_mode"] = mode.into();
        if agent.get("work_mode").is_none() {
            agent["work_mode"] = json!("matter");
        }
        agent["id"] = json!(key);
        agent["kind"] = json!("Agent");
        agent["owner"] = json!(if admin {
            request["owner"].as_str().unwrap_or(owner)
        } else {
            owner
        });
        agent["template"] =
            json!({"id":name,"source":template["source"],"version":template["version"]});
        agent["grants"] = if admin {
            request.get("grants").cloned().unwrap_or(json!({}))
        } else {
            json!({})
        };
        let mut agent = management::normalized(agent)?;
        self.apply_first_use(&mut agent)?;
        self.validate_agent(&agent, None)?;
        Ok(agent)
    }
    pub fn patch_agent(&self, owner: &str, admin: bool, key: &str, patch: Value) -> R<Value> {
        let previous = self.get_agent(owner, admin, key)?;
        let mut a = previous.clone();
        let mut p = patch.clone();
        let fields = p.as_object_mut().ok_or("invalid: expected patch")?;
        let refresh = match fields.remove("refresh_context") {
            None => false,
            Some(request) if request == json!({"scopes":["instructions"]})
                && (fields.contains_key("instructions") || fields.contains_key("system_prompt")) => true,
            Some(_) => return Err("invalid: refresh_context on an Agent patch requires instructions and only the instructions scope".into()),
        };
        fields.remove("context_refresh");
        for k in ["id", "owner", "template", "revision", "expected_revision"] {
            fields.remove(k);
        }
        if !admin
            && ["grants", "allowed_selection", "basic_tools_disabled"]
                .iter()
                .any(|key| fields.contains_key(*key))
        {
            return Err("forbidden: agent grants".into());
        }
        let rev = patch["expected_revision"]
            .as_str()
            .unwrap_or(string(&a, "revision")?)
            .to_string();
        management::owner_patch(&mut a, &mut p)?;
        self.patch_mode(&mut a, &p, admin)?;
        merge(&mut a, &p);
        let a = management::normalized(a)?;
        self.validate_agent(&a, Some(&previous))?;
        self.save_agent(key, a, Some(&rev), owner, refresh)
    }
    // Only for revisioned writes via save_locked. The logical path keeps
    // case-alias checks active on PostgreSQL without consulting a pod's files.
    fn declaration_path(&self, relative: PathBuf) -> R<PathBuf> {
        if crate::database::shared() {
            Ok(relative)
        } else {
            safe(&self.home, &relative)
        }
    }
    fn agent_path(&self, key: &str) -> R<PathBuf> {
        self.declaration_path(PathBuf::from("agents").join(id(key)?).join("agent.yaml"))
    }
    fn save_agent(
        &self,
        key: &str,
        a: Value,
        expect: Option<&str>,
        owner: &str,
        refresh: bool,
    ) -> R<Value> {
        let p = self.agent_path(key)?;
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(loom_core::db::TransactionBehavior::Immediate)
            .map_err(err)?;
        let mut result = Self::save_agent_locked(
            &tx,
            key,
            expect,
            &p,
            a,
            json!({"source":"api","actor":owner}),
        )?;
        if refresh {
            result["context_refresh"] =
                crate::store::refresh_agent_runs(&tx, &result).map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(result)
    }
    fn validate_agent(&self, a: &Value, previous: Option<&Value>) -> R<()> {
        if a.get("work_mode")
            .is_some_and(|v| v != "matter" && v != "session")
        {
            return Err("invalid: expected matter or session work_mode".into());
        }
        modes::validate(a)?;
        matter_routing::validate(a, previous)?;
        if a.get("refresh_context").is_some() || a.get("context_refresh").is_some() {
            return Err("invalid: refresh_context is a PATCH option, not an Agent field".into());
        }
        device_apps::validate(&a["grants"])?;
        crate::config::validate_max_rounds(&a["max_rounds"])
            .map_err(|e| format!("invalid: {e}"))?;
        if !a["context_plugin"].is_null() {
            let instance = id(string(a, "context_plugin")?)?;
            let plugin = self.get("plugin", instance)?;
            let package = self.package_for(&plugin)?;
            lua::validate_context(string(&package, "code")?, instance)?;
        }
        if let Some(e) = a.get("extensions") {
            for (inst, config) in e.as_object().ok_or("invalid: extensions object")? {
                let src = self.package_for(&self.get("plugin", id(inst)?)?)?;
                let s = src["manifest"]
                    .get("agent_config_schema")
                    .ok_or("invalid: target has no Agent configuration schema")?;
                schema(s, config)?;
            }
        }
        self.validate_agent_selection(a, previous)
    }
    fn package_for(&self, i: &Value) -> R<Value> {
        self.get(
            "package",
            &format!("{}/{}", string(i, "package")?, string(i, "version")?),
        )
    }
    fn authorized_members(&self, a: &Value, scope: OiScope) -> R<AuthorizedMembers> {
        let mut tools = ToolDefinitions::new();
        let mut sets = Toolsets::new();
        let mut automatic = BTreeSet::new();
        {
            automatic.insert("set_wakeup".to_owned());
            automatic.extend(DAILY.iter().map(|id| id.to_string()));
        }
        let mut managed_access = BTreeMap::new();
        let mut device_access = BTreeMap::new();
        let grants = &a["grants"];
        let decisions = self.tool_overrides(a)?;
        let local_permissions = self.local_permissions(a, &decisions);
        let mut discovery = access::Discovery::default();
        let workspace_enabled = !matches!(scope, OiScope::Exclude) && self.workspace_enabled();
        for &name in agent_tools::NAMES {
            tools.insert(
                name.into(),
                agent_tools::descriptor(name, a["work_mode"] == "matter"),
            );
            automatic.insert(name.to_owned());
        }
        for name in std::iter::once("set_wakeup").chain(crate::store::matter::NAMES.iter().copied())
        {
            if name == "set_wakeup"
                || array(&a["tools"]).any(|b| b == name || b["tool"] == name)
                || includes(&grants["tools"], name)
            {
                tools.insert(name.into(), builtin(name));
            }
        }
        for (set, group) in [
            ("loom.daily", DAILY),
            ("plugins.authoring", AUTHOR),
            ("plugins.settings", SETTINGS),
        ] {
            let mut members = vec![];
            for &name in group {
                if (DAILY.contains(&name) && name != "send_direct_message")
                    || local_permissions.iter().any(|t| {
                        t["ref"] == "builtin" && t["actions"][0] == name && t["status"] == "allow"
                    })
                {
                    if !DAILY.contains(&name) {
                        automatic.insert(name.to_owned());
                    }
                    tools.insert(name.to_owned(), builtin(name));
                    members.push(name.to_owned());
                }
            }
            sets.insert(set.to_owned(), members);
        }
        // Validate a publication once per instance. Every member is compared
        // against that same plugin version, connection and membership list.
        let mut active_sets = BTreeMap::new();
        for set in self.all("toolset")? {
            if matches!(scope, OiScope::Exclude) && set["source"] == "oi" {
                continue;
            }
            if self.source_enabled(&set)? {
                active_sets.insert(string(&set, "id")?.to_owned(), set);
            }
        }
        let mut oi_settings = BTreeMap::new();
        for src in self.all("tool")? {
            if src["id"] == device_apps::NAME
                || src["id"] == oi_docs::NAME
                || src["id"]
                    .as_str()
                    .is_some_and(|n| access::NAMES.contains(&n))
                || src["id"] == "set_wakeup"
                || src["id"] == "send_direct_message"
                || src["id"]
                    .as_str()
                    .is_some_and(|n| crate::store::matter::NAMES.contains(&n))
                || src["id"]
                    .as_str()
                    .is_some_and(|n| agent_tools::NAMES.contains(&n))
            {
                continue;
            }
            if matches!(scope, OiScope::Exclude) && src["source"] == "oi" {
                continue;
            }
            let name = string(&src, "id")?;
            let own_plugin = src["source"] == "plugin"
                && src["instance"]
                    .as_str()
                    .is_some_and(|i| includes(&grants["plugins"], i))
                && includes(&grants["operations"], "plugins.set_enabled");
            let mut permitted = own_plugin
                || includes(&grants["tools"], name)
                || includes(&src["allowed_agents"], a["id"].as_str().unwrap_or(""));
            if src["source"] == "oi" {
                let instance = string(&src, "instance")?;
                let binding = &src["binding"];
                let managed = &binding["managed"];
                if managed.is_object() && !workspace_enabled {
                    continue;
                }
                // A join status lookup has no Agent and considers only verified,
                // enrolled workspaces. It cannot supply tools to a Run.
                if matches!(scope, OiScope::Enrollment)
                    && managed.get("enrollment_subject").is_none()
                {
                    continue;
                }
                if binding["manager"] == true
                    && (!workspace_enabled || !self.management_allowed(instance, a)?)
                {
                    continue;
                }
                let enrollment = if binding["device_app"].is_object() {
                    Some(&binding["device_app"]["subject"])
                } else {
                    managed.get("enrollment_subject")
                };
                if let Some(subject) = enrollment {
                    let expected = device_access.entry(instance.to_owned()).or_insert_with(|| {
                        self.device_recipient(a["owner"].as_str().unwrap_or_default(), instance)
                            .ok()
                    });
                    if !expected.as_ref().is_some_and(|s| subject == s) {
                        continue;
                    }
                }
                if !managed_access.contains_key(instance) {
                    let access = if matches!(scope, OiScope::Enrollment) {
                        ManagedAccess::Explicit
                    } else {
                        self.managed_access(a, instance)?
                    };
                    managed_access.insert(instance.to_owned(), access);
                }
                if matches!(managed_access[instance], ManagedAccess::Denied) {
                    continue;
                }
                if !oi_settings.contains_key(instance) {
                    oi_settings.insert(instance.to_owned(), self.get("settings", instance)?);
                }
                let settings = &oi_settings[instance];
                if modes::full(a)
                    && settings["workspace_owner"].is_string()
                    && settings["workspace_owner"] != a["owner"]
                    && !self.get("plugin", instance).is_ok_and(|p| {
                        includes(
                            &p["allowed_owners"],
                            a["owner"].as_str().unwrap_or_default(),
                        )
                    })
                {
                    continue;
                }
                let Some(set) = active_sets.get(string(&src, "toolset")?) else {
                    continue;
                };
                if set["source"] != "oi"
                    || set["instance"] != instance
                    || set["instance_revision"] != src["instance_revision"]
                    || set["settings_revision"] != src["settings_revision"]
                    || oi_workspace::binding_revision(settings) != src["settings_revision"]
                    || !includes(&set["members"], name)
                {
                    continue;
                }
                // Only administrative discovery lists all candidates. Dispatch and
                // pinned runs always enforce the Agent's current restriction.
                permitted = if matches!(scope, OiScope::AllInstances | OiScope::Enrollment)
                    || modes::full(a)
                {
                    true
                } else if let Some(choices) = a.get("allowed_selection") {
                    oi_workspace::contains_member(choices, &src, settings)?
                } else {
                    // Only ordinary workspace policy can implicitly admit a
                    // project. An account device always needs an Agent grant.
                    enrollment.is_none()
                        && managed.is_object()
                        && match &managed_access[instance] {
                            ManagedAccess::Automatic => true,
                            ManagedAccess::Admitted(refs) => oi_workspace::admitted(refs, managed),
                            _ => false,
                        }
                };
                if !permitted && matches!(scope, OiScope::AllowedInstances) && !decisions.is_empty()
                {
                    let key = oi_workspace::capability_ref(&src, settings)?;
                    let member = string(binding, "member")?;
                    permitted = self.access_enabled(a)
                        && decisions
                            .get(&(key.clone(), member.to_owned()))
                            .is_some_and(|s| s == "allow")
                        && self.discoverable_member(a, &src, &json!(key), &mut discovery)?;
                }
                if permitted {
                    automatic.insert(name.to_owned());
                }
            }
            if !permitted || src["source"] != "oi" && !self.source_enabled(&src)? {
                continue;
            }
            let mut d = src.clone();
            if let Some(instance) = src["instance"].as_str() {
                d["agent_revision"] = a["revision"].clone();
                d["agent_config_revision"] = json!(sha(&a["extensions"][instance]));
                if src["source"] == "mcp" {
                    d["version"] = self.get("plugin", instance)?["version"].clone();
                    d["settings_revision"] = self
                        .get("settings", instance)
                        .ok()
                        .map(|s| s["revision"].clone())
                        .unwrap_or(Value::Null);
                }
            }
            if let Some(m) = d.as_object_mut() {
                for k in [
                    "code",
                    "url",
                    "credential_ref",
                    "allowed_agents",
                    "settings",
                ] {
                    m.remove(k);
                }
            }
            tools.insert(name.into(), d);
        }
        for (id, set) in active_sets {
            oi_workspace::attach_host_display(&set, &mut tools);
            if set["source"] != "oi" {
                sets.insert(
                    id,
                    array(&set["members"])
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect(),
                );
            }
        }
        self.host_tools.add_authorized(a, &mut tools)?;
        if let Some(gateway) = a["owner"]
            .as_str()
            .and_then(|owner| self.chat_gateway(owner))
        {
            for tool in gateway.tools() {
                let name = string(&tool, "id")?.to_owned();
                automatic.insert(name.clone());
                if tools.insert(name, tool).is_some() {
                    return Err("conflict: reserved Chat tool name".into());
                }
            }
        }
        if let Some(tool) = device_apps::descriptor(&a["grants"]) {
            tools.insert(device_apps::NAME.into(), tool);
            automatic.insert(device_apps::NAME.into());
        }
        // Reading a platform guide does not require a discovery / access workflow.
        // Connection ownership, action scope and the owner's builtin ceiling still apply.
        if let Some(tool) = self.documentation_tool(a)? {
            tools.insert(oi_docs::NAME.into(), tool);
            automatic.insert(oi_docs::NAME.into());
        }
        // This is a per-owner ceiling, never an additive grant. Apply it to
        // discovery, implicit self tools, toolsets and live reauthorization.
        if let Some(limit) = a["owner"].as_str().and_then(|o| self.builtin_limits.get(o)) {
            tools.retain(|name, tool| tool["source"] != "builtin" || limit.contains(name));
            automatic.retain(|name| tools.contains_key(name));
            for members in sets.values_mut() {
                members.retain(|name| tools.contains_key(name));
            }
        }
        if let Some(blocked) = a["basic_tools_disabled"].as_array() {
            for name in blocked.iter().filter_map(Value::as_str) {
                tools.remove(name);
                automatic.remove(name);
                for members in sets.values_mut() {
                    members.retain(|m| m != name);
                }
            }
        }
        Ok(AuthorizedMembers {
            tools,
            sets,
            automatic,
        })
    }
    fn selected_members(&self, a: &Value, scope: OiScope) -> R<Vec<Value>> {
        let AuthorizedMembers {
            mut tools,
            sets,
            automatic: mut chosen,
        } = self.authorized_members(a, scope)?;
        for b in array(&a["tools"]) {
            if let Some(t) = b["tool"].as_str().or(b.as_str()) {
                chosen.insert(t.to_string());
            }
            if let Some(s) = b["toolset"].as_str()
                && let Some(m) = sets.get(s)
            {
                chosen.extend(m.iter().cloned());
            }
        }
        Ok(chosen
            .into_iter()
            .filter_map(|n| tools.remove(&n))
            .collect())
    }
    pub fn tools(&self, owner: &str, admin: bool, agent_id: &str) -> R<Value> {
        let a = self.get_agent(owner, admin, agent_id)?;
        self.selected_tools(&a)
    }
    pub(crate) fn selected_tools(&self, a: &Value) -> R<Value> {
        let defaults = self.default_choices(a)?;
        let (mut tools, _) = self.project_selection(a, &json!({"selection":defaults}), false)?;
        self.filter_policy(
            string(a, "owner")?,
            string(a, "id")?,
            tools.as_array_mut().unwrap(),
        )?;
        Ok(tools)
    }
    pub fn authorize(
        &self,
        owner: &str,
        admin: bool,
        agent_id: &str,
        name: &str,
        snapshot: &Value,
    ) -> R<Value> {
        self.authorize_scoped(owner, admin, agent_id, name, snapshot, &Value::Null)
    }
    pub(crate) fn authorize_scoped(
        &self,
        owner: &str,
        admin: bool,
        agent_id: &str,
        name: &str,
        snapshot: &Value,
        run: &Value,
    ) -> R<Value> {
        let old = if snapshot.is_array() {
            array(snapshot).find(|t| t["id"] == name)
        } else if snapshot["id"] == name {
            Some(snapshot)
        } else {
            None
        }
        .ok_or("forbidden: tool absent from model snapshot")?;
        let now = if old["source"] == "oi" {
            let mut agent = self.get_agent(owner, admin, agent_id)?;
            self.apply_run_access(&mut agent, run)?;
            if let (Some(key), Some(member)) = (
                old["capability_ref"].as_str(),
                old["binding"]["member"].as_str(),
            ) {
                let state = crate::store::permits::tool_state(
                    &self.db()?,
                    string(&agent, "owner")?,
                    agent_id,
                    key,
                    member,
                    "allow",
                )
                .map_err(err)?;
                if state != "allow" {
                    return Err(format!("forbidden: tool permission is {state}"));
                }
            }
            self.recheck_oi(&agent, old)?
        } else {
            self.tools_with_pinned_oi(owner, admin, agent_id, &[])?
        };
        self.checked_member(old, &now)
    }

    /// Rebuild a selection once per authorization scope, never once per action.
    /// Scope and revision checks are identical to direct dispatch. This cache
    /// lives only while constructing one delegation and never crosses a call.
    pub(crate) fn delegation_directory(
        &self,
        owner: &str,
        agent: &str,
        snapshot: &Value,
        run: &Value,
    ) -> R<Vec<Value>> {
        let mut agent = self.get_agent(owner, false, agent)?;
        self.apply_run_access(&mut agent, run)?;
        let mut scopes = BTreeMap::new();
        let mut live = Vec::new();
        for old in array(snapshot) {
            let scope = if old["source"] == "oi" {
                json!([
                    old["binding"]["workspace"],
                    old["toolset"],
                    old["binding"]["managed"].is_null()
                ])
                .to_string()
            } else {
                String::new()
            };
            let dir = scopes.entry(scope).or_insert_with(|| {
                if old["source"] == "oi" {
                    self.recheck_oi(&agent, old)
                } else {
                    self.merge_pinned_oi(&agent, &[])
                }
            });
            if let Ok(now) = dir
                && let Ok(mut t) = self.checked_member(old, now)
            {
                // The model refers to this Run's alias, even if the live
                // presentation has changed since selection.
                t["model_name"] = old["model_name"].clone();
                for key in ["target", "target_required", "native_app"] {
                    if let Some(value) = old.get(key) {
                        t[key] = value.clone();
                    }
                }
                live.push(t);
            }
        }
        self.filter_policy(owner, string(&agent, "id")?, &mut live)?;
        Ok(live)
    }

    // Restrict implicit Chat tools to host-admitted Chat runs, even if
    // another Session of the same Agent is active at the same time.
    pub(crate) fn chat_matter_member(&self, owner: &str, run: &Value, name: &str) -> Option<Value> {
        if !matches!(name, "start_matter" | "forward_to_matter")
            || run["chat_input"] != true
            || (name == "forward_to_matter" && run["chat_has_targets"] != true)
            || self.chat_gateway(owner).is_none()
            || run["context_branch"].is_object()
            || self
                .builtin_limits
                .get(owner)
                .is_some_and(|l| !l.contains(name))
        {
            return None;
        }
        let mut t = builtin(name);
        if name == "forward_to_matter" {
            // The host already supplies a trusted return address and event.
            // Exposing generic evidence references here invites mixing Chat
            // message IDs with RA events and adds no authority.
            t["input_schema"]["properties"]
                .as_object_mut()?
                .remove("evidence_refs");
            t["description"] = json!(
                "Transfer the current RA event to a DIFFERENT existing Matter of this Agent in the same chat. Supply its matter_id, the evt_ event_id and an instruction. Coordinate who follows up. Each sender chooses audience and channel."
            );
        }
        t["chat_only"] = true.into();
        Some(t)
    }

    fn checked_member(&self, old: &Value, now: &Value) -> R<Value> {
        let curr = array(now)
            .find(|t| t["id"] == old["id"])
            .ok_or("forbidden: tool binding revoked")?;
        if curr["source"] != old["source"]
            || curr["revision"] != old["revision"]
            || curr["settings_revision"] != old["settings_revision"]
            || curr["agent_config_revision"] != old["agent_config_revision"]
        {
            return Err("conflict: tool binding changed".into());
        }
        Ok(curr.clone())
    }
    pub async fn execute_tracked(
        &self,
        scope: ToolScope<'_>,
        name: &str,
        args: Value,
        context: &Value,
        tracking: &Value,
        run: &Value,
    ) -> R<Value> {
        let ToolScope {
            owner,
            agent: agent_id,
            directory: snapshot,
        } = scope;
        let tool = self.authorize_scoped(owner, false, agent_id, name, snapshot, run)?;
        schema(&tool["input_schema"], &args)?;
        let a = self.get_agent(owner, false, agent_id)?;
        if tool["source"] == "builtin" {
            return self.builtin_call(owner, &a, name, args).await;
        }
        let raw = self.get("tool", name)?;
        if raw["revision"] != tool["revision"] {
            return Err("conflict: tool binding changed".into());
        }
        let inst = raw["instance"].as_str().unwrap_or("");
        if !inst.is_empty() && tool["agent_config_revision"] != sha(&a["extensions"][inst]) {
            return Err("conflict: Agent plugin configuration changed".into());
        }
        let mut ctx = json!({"agent_id":agent_id,"agent_config":a["extensions"][inst],"settings":raw["settings"]});
        if let Some(note) = context.get("note")
            && note["note_ref"].is_string()
            && note["note_ref"] == args["note_ref"]
        {
            ctx["note"] = note.clone();
        }
        let result = match raw["source"].as_str() {
            Some("home") => lua::run(string(&raw, "code")?, &ctx, &args)?,
            Some("plugin") => lua::run_package(
                string(&raw, "code")?,
                string(&raw, "local_id")?,
                &ctx,
                &args,
            )?,
            Some("mcp" | "oi") => {
                self.remote_call(&raw, &args, tracking, || {
                    self.authorize_scoped(owner, false, agent_id, name, snapshot, run)
                        .map(|_| ())
                })
                .await?
            }
            _ => return Err("invalid: tool source".into()),
        };
        if let Some(s) = raw.get("output_schema") {
            let data = if matches!(raw["source"].as_str(), Some("mcp" | "oi")) {
                result
                    .get("structuredContent")
                    .ok_or("invalid: missing structured result")?
            } else {
                &result
            };
            schema(s, data)?
        }
        Ok(result)
    }
}
