use super::*;

const ACTIONS: [&str; 11] = [
    "list_directory",
    "find_files",
    "search_content",
    "read_file",
    "write_file",
    "edit_file",
    "view_image",
    "exec_command",
    "write_stdin",
    "list_skills",
    "read_skill",
];
const RESERVED: [&str; 4] = [
    "code_exec",
    "search_tools",
    "goal_complete",
    "session_control",
];

fn workspace_name(prefix: &str, member: &str) -> R<String> {
    let name = format!("{prefix}_{member}");
    if prefix.is_empty()
        || member.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(format!(
            "invalid: Workspace function {name} must fit 64 ASCII letters, digits, underscores or hyphens; shorten the Host alias or the published member"
        ));
    }
    Ok(name)
}

pub(super) fn service_name(settings: &Value, service: &str, member: &str) -> R<String> {
    let prefix = settings["service_aliases"]
        .get(service)
        .and_then(Value::as_str)
        .unwrap_or(service);
    // Deferred aliases are Lua/search strings, never provider function names.
    // OI Service IDs may contain dots; the lookup table resolves them literally.
    id(prefix)?;
    Ok(format!("{prefix}_{member}"))
}

pub fn validate_workspace_selector(workspace: &Value) -> R<()> {
    if workspace.is_null() {
        return Ok(());
    }
    if workspace.as_object().is_none_or(|v| v.len() != 2) {
        return Err("invalid: workspace requires only instance and workspace_ref".into());
    }
    id(string(workspace, "instance")?)?;
    id(string(workspace, "workspace_ref")?)?;
    Ok(())
}

pub(super) fn check_names(tools: &[Value]) -> R<()> {
    // Lua accepts exact logical IDs and aliases. An alias must never conceal another
    // member of the Run, even if only one of the two is in the provider's tools[].
    let mut names = BTreeMap::new();
    for tool in tools {
        let id = string(tool, "id")?;
        if tool["direct"] == true || tool["source"] == "oi" {
            let name = if tool["source"] == "oi" {
                string(tool, "model_name")?.to_owned()
            } else {
                crate::engine::model_name(tool, id)
            };
            if RESERVED.contains(&name.as_str()) {
                return Err(format!(
                    "conflict: model tool {name} is reserved by the host"
                ));
            }
            if let Some(previous) = names.insert(name.clone(), id) {
                return Err(format!(
                    "conflict: model tool {name} is published by {previous} and {id}"
                ));
            }
        }
    }
    for tool in tools {
        let id = string(tool, "id")?;
        if let Some(other_id) = names.get(id)
            && *other_id != id
        {
            return Err(format!(
                "conflict: model tool {id} is an alias of {other_id} and a logical tool ID"
            ));
        }
    }
    Ok(())
}

// The transport package is immutable on existing HOME installations. These
// host-owned selection settings extend its schema without replacing its source.
pub(super) fn settings_schema(package: &Value) -> Option<Value> {
    let mut def = package["manifest"].get("settings_schema")?.clone();
    if package["id"] == "internal-tools" && bundled::is_official(package) {
        let name =
            json!({"type":"string","minLength":1,"maxLength":64,"pattern":"^[a-zA-Z0-9_-]+$"});
        let identifier = json!({"type":"string","minLength":1,"maxLength":128});
        def["properties"]["transport"] = json!({"enum":["mcp","oi-http"]});
        def["properties"]["ois_instance_id"] = identifier.clone();
        def["required"] = json!(["base_url"]);
        def["if"] =
            json!({"required":["transport"],"properties":{"transport":{"const":"oi-http"}}});
        def["then"] = json!({"required":["ois_instance_id"]});
        def["else"] = json!({"required":["catalog_service","catalog_credential_ref"]});
        def["properties"]["service_aliases"] = json!({"type":"object","additionalProperties":name});
        def["properties"]["workspaces"] = json!({
            "type":"array","items":{"type":"object","additionalProperties":false,
                "required":["workspace_ref","service","host","channel"],
                "properties":{"workspace_ref":identifier,"host":name,"service":identifier,"channel":identifier,
                    "members":{"type":"object","minProperties":1,"propertyNames":{"enum":ACTIONS},
                        "additionalProperties":name}}}
        });
    }
    Some(def)
}

pub(super) fn validate_settings(package: &Value, settings: &Value) -> R<()> {
    if let Some(def) = settings_schema(package) {
        schema(&def, settings)?;
    }
    if package["id"] != "internal-tools" || !bundled::is_official(package) {
        return Ok(());
    }
    if settings["transport"] == "oi-http" {
        crate::api::oi_connect::origin(string(settings, "base_url")?).map_err(err)?;
        id(string(settings, "ois_instance_id")?)?;
    }
    let mut refs = BTreeSet::new();
    for profile in array(&settings["workspaces"]) {
        let reference = id(string(profile, "workspace_ref")?)?;
        id(string(profile, "service")?)?;
        id(string(profile, "channel")?)?;
        if !refs.insert(reference) {
            return Err(format!("invalid: duplicate OI workspace_ref {reference}"));
        }
        let mut published = BTreeSet::new();
        for (_, member) in members(profile) {
            if !published.insert(member) {
                return Err(format!("invalid: duplicate Workspace member {member}"));
            }
            workspace_name(string(profile, "host")?, member)?;
        }
    }
    Ok(())
}

fn members(profile: &Value) -> impl Iterator<Item = (&str, &str)> {
    ACTIONS.into_iter().filter_map(|action| {
        if profile["members"].is_null() {
            Some((action, action))
        } else {
            profile["members"]
                .get(action)?
                .as_str()
                .map(|name| (action, name))
        }
    })
}

fn role<'a>(profile: &'a Value, tool: &Value) -> Option<&'a str> {
    let binding = &tool["binding"];
    if binding["service"] != profile["service"]
        || binding["source"]["channel"] != profile["channel"]
    {
        return None;
    }
    members(profile).find_map(|(action, member)| {
        (binding["member"] == member && binding["source"]["action"] == action).then_some(action)
    })
}

fn ordinary_workspace_member(settings: &Value, profile: &Value, tool: &Value) -> bool {
    let binding = &tool["binding"];
    let source = &binding["source"];
    if source["channel"] != profile["channel"]
        || source["action"]
            .as_str()
            .is_none_or(|name| ACTIONS.contains(&name))
    {
        return false;
    }
    // A formerly reserved published name stays hidden if its Action changes
    // type. It must never fall through and become an ordinary deferred tool.
    !array(&settings["workspaces"])
        .filter(|p| p["service"] == profile["service"])
        .any(|p| members(p).any(|(_, name)| binding["member"] == name))
}

impl Catalog {
    fn merge_pinned_oi(&self, agent: &Value, pinned: &[Value]) -> R<Value> {
        let mut tools = self.selected_members(agent, false)?;
        tools.extend(pinned.iter().filter(|t| t["source"] == "oi").cloned());
        tools.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        check_names(&tools)?;
        Ok(json!(tools))
    }

    pub fn tools_with_pinned_oi(
        &self,
        owner: &str,
        admin: bool,
        agent_id: &str,
        pinned: &[Value],
    ) -> R<Value> {
        self.merge_pinned_oi(&self.get_agent(owner, admin, agent_id)?, pinned)
    }

    /// A persisted Session remains conversational if its OI selection is lost.
    /// Selecting a new Workspace or authorizing a call always uses the strict path.
    pub fn run_tools(
        &self,
        owner: &str,
        admin: bool,
        agent_id: &str,
        workspace: &Value,
    ) -> R<(Value, Option<String>)> {
        let agent = self.get_agent(owner, admin, agent_id)?;
        match self.workspace_directory(&agent, workspace) {
            Ok(directory) => Ok((directory, None)),
            Err(reason) if !workspace.is_null() => {
                Ok((self.merge_pinned_oi(&agent, &[])?, Some(reason)))
            }
            Err(reason) => Err(reason),
        }
    }

    pub fn tools_for_workspace(
        &self,
        owner: &str,
        admin: bool,
        agent_id: &str,
        workspace: &Value,
    ) -> R<Value> {
        self.workspace_directory(&self.get_agent(owner, admin, agent_id)?, workspace)
    }

    pub fn workspaces_for(&self, owner: &str, admin: bool, agent_id: &str) -> R<Value> {
        let agent = self.get_agent(owner, admin, agent_id)?;
        let selected = self.selected_members(&agent, true)?;
        let instances: BTreeSet<_> = selected
            .iter()
            .filter(|t| t["source"] == "oi")
            .filter_map(|t| t["instance"].as_str())
            .collect();
        let mut options = Vec::new();
        for instance in instances {
            let settings = self.get("settings", instance)?;
            for p in array(&settings["workspaces"]) {
                let roles: Vec<_> = selected
                    .iter()
                    .filter(|t| t["instance"] == instance && t["source"] == "oi")
                    .filter_map(|t| role(p, t))
                    .collect();
                if !roles.is_empty() {
                    options.push(
                        json!({"instance":instance,"workspace_ref":p["workspace_ref"],
                        "service":p["service"],"host":p["host"],"actions":roles}),
                    );
                }
            }
        }
        Ok(json!(options))
    }

    pub(super) fn workspace_directory(&self, agent: &Value, workspace: &Value) -> R<Value> {
        let mut tools = self.selected_members(agent, true)?;
        let mut connections = BTreeMap::new();
        for tool in tools.iter_mut().filter(|t| t["source"] == "oi") {
            let instance = string(tool, "instance")?;
            if !connections.contains_key(instance) {
                connections.insert(instance.to_owned(), self.get("settings", instance)?);
            }
            let settings = &connections[instance];
            if settings["revision"] != tool["settings_revision"] {
                return Err("conflict: OIS connection changed during tool selection".into());
            }
            // Also normalize catalogs synchronized before tools became deferred.
            tool["model_name"] = json!(service_name(
                settings,
                string(&tool["binding"], "service")?,
                string(&tool["binding"], "member")?
            )?);
            tool["direct"] = json!(false);
        }
        if !workspace.is_null() {
            let instance = string(workspace, "instance")?;
            let reference = string(workspace, "workspace_ref")?;
            let settings = connections
                .get(instance)
                .ok_or("forbidden: Workspace unavailable to this Agent")?;
            if workspace
                .get("settings_revision")
                .is_some_and(|v| *v != settings["revision"])
            {
                return Err("conflict: Workspace binding changed since this Run started".into());
            }
            let p = array(&settings["workspaces"])
                .find(|p| p["workspace_ref"] == reference)
                .ok_or("forbidden: unknown Workspace for this connection")?;
            let mut found = false;
            let mut active = Vec::new();
            for mut tool in tools {
                if tool["source"] == "oi"
                    && tool["instance"] == instance
                    && tool["binding"]["service"] == p["service"]
                {
                    if role(p, &tool).is_some() {
                        tool["model_name"] = json!(workspace_name(
                            string(p, "host")?,
                            string(&tool["binding"], "member")?
                        )?);
                        tool["direct"] = json!(true);
                        found = true;
                    } else if !ordinary_workspace_member(settings, p, &tool) {
                        continue;
                    }
                    tool["binding"]["workspace"] = json!({"instance":instance,"workspace_ref":reference,
                        "host":p["host"],"settings_revision":settings["revision"]});
                }
                active.push(tool);
            }
            if !found {
                return Err(
                    "forbidden: Workspace has no selected and granted members on its channel"
                        .into(),
                );
            }
            // Today's OI transport addresses a fixed channel/app/action. Distinct
            // project names cannot create isolated directories on a shared source.
            if array(&settings["workspaces"]).count() > 1 {
                let registered = self.all("tool")?;
                for tool in active
                    .iter()
                    .filter(|t| !t["binding"]["workspace"].is_null())
                {
                    let source = &tool["binding"]["source"];
                    for other in array(&settings["workspaces"])
                        .filter(|other| other["workspace_ref"] != reference)
                    {
                        if registered.iter().any(|t| {
                            t["source"] == "oi"
                                && t["instance"] == instance
                                && t["binding"]["source"] == *source
                                && role(other, t).is_some()
                        }) {
                            return Err(format!(
                                "conflict: Workspaces {reference} and {} share a fixed OI source; bind distinct project instances",
                                string(other, "workspace_ref")?
                            ));
                        }
                    }
                }
            }
            tools = active;
        }
        check_names(&tools)?;
        Ok(json!(tools))
    }

    pub(super) fn oi_presentation_upgrade(&self, old: &Value, curr: &Value) -> R<bool> {
        if old["source"] != "oi" || curr["source"] != "oi" {
            return Ok(false);
        }
        let id = string(old, "id")?;
        let mut previous = self.version("tool", id, string(old, "revision")?)?;
        let mut current = self.version("tool", id, string(curr, "revision")?)?;
        if previous["direct"] != true
            || current["direct"] != false
            || previous["model_name"] != previous["local_id"]
        {
            return Ok(false);
        }
        for def in [&mut previous, &mut current] {
            let data = def.as_object_mut().ok_or("invalid: stored tool revision")?;
            for key in ["direct", "model_name", "revision"] {
                data.remove(key);
            }
        }
        Ok(previous == current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_session_can_chat_after_workspace_is_unavailable() {
        let home = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(home.path()).unwrap();
        catalog
            .create_agent("owner", false, json!({"id":"assistant"}))
            .unwrap();
        let selected = json!({"instance":"office","workspace_ref":"one","settings_revision":"old"});
        assert!(
            catalog
                .tools_for_workspace("owner", false, "assistant", &selected)
                .is_err()
        );
        let (tools, reason) = catalog
            .run_tools("owner", false, "assistant", &selected)
            .unwrap();
        assert!(reason.is_some());
        assert!(array(&tools).all(|t| t["source"] != "oi"));
        assert!(array(&tools).any(|t| t["id"] == "read_note"));
        let pinned =
            json!({"id":"office.a.read","model_name":"mac_read","direct":true,"source":"oi"});
        let refreshed = catalog
            .tools_with_pinned_oi("owner", false, "assistant", &[pinned])
            .unwrap();
        assert!(array(&refreshed).any(|t| t["model_name"] == "mac_read"));
        assert!(array(&refreshed).any(|t| t["id"] == "read_note"));
    }

    #[test]
    fn only_the_selected_project_is_addressable_within_a_shared_service() {
        let home = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(home.path()).unwrap();
        let inst = catalog
            .save(
                "plugin",
                "office",
                json!({"id":"office","enabled":true}),
                None,
                None,
            )
            .unwrap();
        let settings = catalog.save("settings","office",json!({"workspaces":[
            {"workspace_ref":"one","service":"bench","channel":"ch","host":"mac","members":{"read_file":"one_read"}},
            {"workspace_ref":"two","service":"bench","channel":"ch","host":"mac","members":{"read_file":"two_read"}}
        ]}),None,None).unwrap();
        let set = "office.bench";
        let tools = [
            "one_read",
            "two_read",
            "start_build",
            "windows_build",
            "unassigned_read",
        ]
        .map(|name| format!("{set}.{name}"));
        catalog.save("toolset",set,json!({"id":set,"source":"oi","instance":"office","service":"bench",
            "instance_revision":inst["revision"],"settings_revision":settings["revision"],"members":tools,"ready":true}),None,None).unwrap();
        for (name, app, channel, action, id) in [
            ("one_read", "fs-one", "ch", "read_file", &tools[0]),
            ("two_read", "fs-two", "ch", "read_file", &tools[1]),
            ("start_build", "ci", "ch", "start", &tools[2]),
            ("windows_build", "ci", "elsewhere", "start", &tools[3]),
            ("unassigned_read", "fs-other", "ch", "read_file", &tools[4]),
        ] {
            catalog.save("tool",id,json!({"id":id,"source":"oi","instance":"office","toolset":set,
                "binding":{"service":"bench","member":name,"source":{"channel":channel,"action":action,"app":app}},
                "local_id":name,"model_name":name,"direct":true,"settings_revision":settings["revision"],"instance_revision":inst["revision"]}),
                None,None).unwrap();
        }
        let agent = json!({"id":"agent","tools":[{"toolset":set}],"grants":{"toolsets":[set]}});
        let mut selected = json!({"instance":"office","workspace_ref":"one","settings_revision":settings["revision"]});
        let projected = catalog.workspace_directory(&agent, &selected).unwrap();
        assert_eq!(projected.as_array().unwrap().len(), 2);
        assert_eq!(projected[0]["model_name"], "mac_one_read");
        assert_eq!(projected[0]["binding"]["source"]["app"], "fs-one");
        assert_eq!(projected[0]["direct"], true);
        assert_eq!(projected[1]["model_name"], "bench_start_build");
        assert_eq!(projected[1]["direct"], false);
        assert_eq!(projected[1]["binding"]["workspace"]["workspace_ref"], "one");
        let plain = catalog.workspace_directory(&agent, &Value::Null).unwrap();
        assert_eq!(plain[0]["model_name"], "bench_one_read");
        assert_eq!(plain[0]["direct"], false);
        selected["settings_revision"] = json!("changed");
        assert!(catalog.workspace_directory(&agent, &selected).is_err());
        selected["settings_revision"] = settings["revision"].clone();
        let mut other = catalog.get("tool", &tools[1]).unwrap();
        other["binding"]["source"]["app"] = json!("fs-one");
        catalog.save("tool", &tools[1], other, None, None).unwrap();
        assert!(
            catalog
                .workspace_directory(&agent, &selected)
                .unwrap_err()
                .contains("share a fixed OI source")
        );
    }

    #[test]
    fn provider_alias_checks_include_deferred_members_and_lua_id_collisions() {
        let deferred =
            json!({"id":"office.a.read","direct":false,"source":"oi","model_name":"mac_read"});
        let direct =
            json!({"id":"other.a.read","direct":true,"source":"oi","model_name":"mac_read"});
        assert!(
            check_names(&[deferred.clone(), direct])
                .unwrap_err()
                .contains("mac_read")
        );
        assert!(check_names(&[deferred, json!({"id":"mac_read","direct":false})]).is_err());
        assert_eq!(
            service_name(
                &json!({"service_aliases":{"a.b":"team"}}),
                "a.b",
                "read_item"
            )
            .unwrap(),
            "team_read_item"
        );
        assert_eq!(
            service_name(&Value::Null, "a.b", "read_item").unwrap(),
            "a.b_read_item"
        );
        let long_member = "r".repeat(64);
        assert_eq!(
            service_name(&Value::Null, "workspace", &long_member)
                .unwrap()
                .len(),
            74
        );
        assert!(workspace_name("mac", &long_member).is_err());
    }

    #[test]
    fn immutable_transport_package_accepts_workspace_settings_without_a_home_upgrade() {
        let home = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(home.path()).unwrap();
        let pkg = catalog.get("package", "internal-tools/1.0.0").unwrap();
        let p = json!({"workspace_ref":"one","service":"bench","host":"mac","channel":"mac-1","members":{"view_image":"preview"}});
        let mut settings = json!({"base_url":"http://localhost:9876","catalog_service":"catalog",
            "catalog_credential_ref":"directory","workspaces":[p]});
        validate_settings(&pkg, &settings).unwrap();
        settings["workspaces"].as_array_mut().unwrap().push(p);
        assert!(
            validate_settings(&pkg, &settings)
                .unwrap_err()
                .contains("duplicate OI workspace_ref")
        );
    }

    #[test]
    fn old_tool_snapshot_survives_presentation_change_but_never_a_rebound_source() {
        let home = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(home.path()).unwrap();
        let id = "office.bench.read";
        let mut raw = json!({"id":id,"source":"oi","local_id":"read","model_name":"read","direct":true,
            "binding":{"service":"bench","member":"read","source":{"channel":"a","app":"fs","action":"read_file"}}});
        let old = catalog.save("tool", id, raw.clone(), None, None).unwrap();
        raw["direct"] = json!(false);
        raw["model_name"] = json!("bench_read");
        let new = catalog.save("tool", id, raw.clone(), None, None).unwrap();
        assert!(catalog.oi_presentation_upgrade(&old, &new).unwrap());
        raw["binding"]["source"]["app"] = json!("another_fs");
        let rebound = catalog.save("tool", id, raw, None, None).unwrap();
        assert!(!catalog.oi_presentation_upgrade(&old, &rebound).unwrap());
    }
}
