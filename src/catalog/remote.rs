//! Standard OIC actions. The native adapter authenticates the sender and
//! runs these handlers inside the receipt's transaction. Never accept identity
//! or grants from the action body.
use super::management::{self, history, page, project, receipt};
use super::*;
use loom_core::db::Connection;

// Settings can also be changed by the operator without changing the instance YAML.
fn plugin_view(p: &Value, settings: &Value) -> Value {
    let revision = if settings["revision"].is_string() {
        json!(sha(&json!([p["revision"], settings["revision"]])))
    } else {
        p["revision"].clone()
    };
    json!({"id":p["id"],"package":p["package"],"version":p["version"],"enabled":p["enabled"],"revision":revision})
}
fn check_scope(entry: &Value, scope: &str, key: &str) -> R<()> {
    if !includes(&entry[scope], id(key)?) {
        return Err("forbidden: outside published scope".into());
    }
    Ok(())
}

impl Catalog {
    pub(crate) fn remote_action(
        &self,
        c: &Connection,
        entry: &Value,
        action: &str,
        args: &Value,
        actor: Option<&str>,
        request_id: &str,
        preview: bool,
    ) -> R<Value> {
        let owner = string(entry, "owner")?;
        let fields: Vec<_> = array(&entry["fields"]).filter_map(Value::as_str).collect();
        let apply = |agent: &Value, patch: &Value, restoring: bool| {
            // Setting a model through OI requires both the target's
            // current allowance and the publisher's explicit delegation.
            if let Some(model) = patch.get("model").filter(|m| !m.is_null()) {
                let ids = model
                    .as_str()
                    .or(model["default"].as_str())
                    .into_iter()
                    .chain(array(&model["fallbacks"]).filter_map(Value::as_str));
                if ids.into_iter().any(|m| !includes(&entry["models"], m)) {
                    return Err("forbidden: model outside published scope".to_owned());
                }
            }
            self.limited_patch(agent, patch, &fields, restoring)
        };
        let audit = json!({"source":action,"request_id":request_id,"actor":actor,"principal":entry["principal"],"instance_ref":entry["instance_ref"]});
        let allowed = |a: &Value| {
            a["owner"] == owner
                && a["id"]
                    .as_str()
                    .is_some_and(|key| includes(&entry["agents"], key))
        };
        match action {
            "agent.list" => {
                let visible = ["name", "description", "work_mode"]
                    .into_iter()
                    .filter(|k| entry.get("read_fields").is_none_or(|f| includes(f, k)))
                    .collect::<Vec<_>>();
                let names = self
                    .all("agent")?
                    .into_iter()
                    .filter(allowed)
                    .map(|a| project(a, &json!(visible)))
                    .collect();
                page(names, args)
            }
            "agent.create" | "agent.update" | "agent.restore" | "agent.delete" => {
                let creating = action == "agent.create";
                let key = if creating {
                    string(args, "new_id")?
                } else {
                    string(args, "target")?
                };
                let mut spec = args.get("desired").cloned().unwrap_or(json!({}));
                let mut a = if creating {
                    let name = string(&spec, "name")?.to_owned();
                    if name.trim().is_empty() {
                        return Err("invalid: empty name".into());
                    }
                    spec.as_object_mut().unwrap().remove("name");
                    let mut request = json!({"id":key, "name":name, "template":{"id":"standard", "source":"loom"}});
                    // Only the trusted publisher can supply limits. Explicit empty
                    // selections intentionally suppress automatic site defaults.
                    for field in ["grants", "allowed_selection", "self_management"] {
                        if let Some(value) = entry["delegate"].get(field) {
                            request[field] = value.clone();
                        }
                    }
                    self.prepare_agent(owner, true, request)?
                } else {
                    check_scope(entry, "agents", key)?;
                    if actor == Some(key) {
                        return Err("forbidden: local self-management required".into());
                    }
                    self.get_agent(owner, false, key)?
                };
                if !creating && !preview && a["revision"] != args["expected_revision"] {
                    return Err("conflict: stale Agent revision".into());
                }
                let restore = action == "agent.restore";
                if action == "agent.delete" {
                    if !preview {
                        return Self::retire_agent_locked(c, &a, audit);
                    }
                    return Ok(json!({"id":key, "revision":a["revision"], "will_delete":true}));
                }
                if restore {
                    spec = self.restore_patch(&a, &fields, string(args, "revision")?)?;
                }
                let mut resolved = json!({});
                if spec.get("capabilities").is_some() || spec["model"].is_string() {
                    if spec.get("capabilities").is_some() && !fields.contains(&"default_selection")
                    {
                        return Err("forbidden: selection".into());
                    }
                    if spec.get("model").is_some() && !fields.contains(&"model") {
                        return Err("forbidden: model".into());
                    }
                    let mut r =
                        self.resolve_management_spec(owner, &spec, &a["allowed_selection"])?;
                    // The model resolver also serves the local operator. Never return
                    // the owner's complete model catalog to a delegated caller.
                    for (kind, options) in [("missing", "available"), ("choices", "candidates")] {
                        if let Some(issues) = r[kind].as_array_mut() {
                            for issue in issues.iter_mut().filter(|item| item["model"].is_string())
                            {
                                if let Some(models) = issue[options].as_array_mut() {
                                    models.retain(|m| array(&entry["models"]).any(|id| id == m));
                                }
                            }
                        }
                    }
                    if array(&r["missing"]).next().is_some()
                        || array(&r["choices"]).next().is_some()
                    {
                        if !preview {
                            return Err("conflict: resources changed".into());
                        }
                        return Ok(
                            json!({"status":"needs_input","missing":r["missing"],"choices":r["choices"]}),
                        );
                    }
                    resolved = r["resolved"].clone();
                    spec = r["desired"].clone();
                }
                if creating && let Some(ins) = spec.get_mut("instructions") {
                    if let Some(base) = ins.as_object_mut().and_then(|m| m.remove("owner")) {
                        if !fields.contains(&"instructions.owner") || !base.is_string() {
                            return Err("forbidden: initial instructions".into());
                        }
                        a["instructions"]["owner"] = base;
                    }
                    if ins == &json!({}) {
                        spec.as_object_mut().unwrap().remove("instructions");
                    }
                    a = management::normalized(a)?;
                }
                let next = if creating && spec == json!({}) {
                    a.clone()
                } else {
                    apply(&a, &spec, restore)?
                };
                self.validate_agent(&next, (!creating).then_some(&a))?;
                let show_mode = entry
                    .get("read_fields")
                    .is_none_or(|fields| includes(fields, "work_mode"));
                if preview {
                    let mut result = json!({"id":key,"revision":a["revision"],"resolved":resolved,
                        "fields":args["desired"].as_object().map(|m|m.keys().collect::<Vec<_>>()),
                        "_candidate":sha(&next)});
                    if show_mode {
                        result["work_mode"] =
                            json!(next["work_mode"].as_str().unwrap_or("session"));
                    }
                    return Ok(result);
                }
                let rev = if creating {
                    ""
                } else {
                    string(args, "expected_revision")?
                };
                let saved = Self::save_agent_locked(
                    c,
                    key,
                    Some(rev),
                    &self.agent_path(key)?,
                    next,
                    audit,
                )?;
                let mode = json!(saved["work_mode"].as_str().unwrap_or("session"));
                let mut result = if creating {
                    project(saved, &json!(["name"]))
                } else {
                    receipt(&saved, &spec)
                };
                if show_mode {
                    result["work_mode"] = mode;
                }
                Ok(result)
            }
            "agent.read" | "agent.history" => {
                let key = string(args, "target")?;
                check_scope(entry, "agents", key)?;
                let a = self.get_agent(owner, false, key)?;
                if action == "agent.read" {
                    let mut result = project(a, &args["fields"]);
                    if let Some(read) = entry.get("read_fields") {
                        result.as_object_mut().unwrap().retain(|k, _| {
                            matches!(k.as_str(), "id" | "revision") || includes(read, k)
                        });
                    }
                    return Ok(result);
                }
                let mut log = history(c, key, args)?;
                for item in log["items"].as_array_mut().unwrap() {
                    item.as_object_mut().unwrap().retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "revision" | "previous_revision" | "at" | "source" | "restored_from"
                        )
                    });
                }
                Ok(log)
            }
            "runtime.plugins" | "runtime.plugin" => {
                if action == "runtime.plugin" {
                    let key = string(args, "target")?;
                    check_scope(entry, "plugins", key)?;
                    return Ok(plugin_view(
                        &self.get("plugin", key)?,
                        &self.get("settings", key).unwrap_or(Value::Null),
                    ));
                }
                page(
                    self.all("plugin")?
                        .iter()
                        .filter(|i| array(&entry["plugins"]).any(|key| *key == i["id"]))
                        .map(|p| {
                            plugin_view(
                                p,
                                &self
                                    .get("settings", p["id"].as_str().unwrap_or(""))
                                    .unwrap_or(Value::Null),
                            )
                        })
                        .collect(),
                    args,
                )
            }
            "runtime.install_plugin" => self.remote_install(c, entry, &args["desired"], preview),
            "runtime.update_plugin" => self.remote_plugin(c, entry, args, preview),
            "capability.models" => {
                let models = match self.models.read() {
                    Ok(value) => value,
                    Err(value) => value.into_inner(),
                };
                page(
                    models
                        .iter()
                        .filter(|m| includes(&entry["models"], m))
                        .map(|m| json!({"id":m}))
                        .collect(),
                    args,
                )
            }
            "capability.tools"
            | "capability.toolsets"
            | "capability.workspaces"
            | "capability.apps" => {
                if let Some(key) = args["target"].as_str() {
                    check_scope(entry, "agents", key)?;
                }
                let mut rows = BTreeMap::new();
                for a in self
                    .all("agent")?
                    .iter()
                    .filter(|a| allowed(a) && args.get("target").is_none_or(|id| *id == a["id"]))
                {
                    let key = string(a, "id")?;
                    let data = match action {
                        "capability.workspaces" => self.workspaces_for(owner, false, key, false)?,
                        "capability.apps" => self.capabilities_for(owner, false, key, false)?,
                        _ => {
                            let mut options = self.tool_options(owner, false, key)?;
                            if action == "capability.tools" {
                                let mut tools = options["tools"].take();
                                if let Some(set) = args["toolset"].as_str() {
                                    let members =
                                        array(&options["toolsets"]).find(|g| g["id"] == set);
                                    tools.as_array_mut().unwrap().retain(|tool| {
                                        members.is_some_and(|s| {
                                            array(&s["members"]).any(|v| v == &tool["id"])
                                        })
                                    });
                                }
                                tools
                            } else {
                                options["toolsets"].take()
                            }
                        }
                    };
                    for row in array(&data) {
                        rows.insert(row.to_string(), row.clone());
                    }
                }
                page(rows.into_values().collect(), args)
            }
            _ => Err("invalid: unsupported catalog operation".into()),
        }
    }

    // Sources are pre-approved packages or explicitly pinned inline releases.
    // This endpoint never fetches a model-supplied URL or executes shell code.
    fn remote_install(
        &self,
        c: &Connection,
        entry: &Value,
        args: &Value,
        preview: bool,
    ) -> R<Value> {
        let key = id(string(args, "package")?)?;
        let ver = id(string(args, "version")?)?;
        check_scope(entry, "packages", key)?;
        resources::editable_package(key)?;
        let src = &args["source"];
        let source = if let Some(name) = src.as_str() {
            entry["sources"]
                .get(name)
                .ok_or("forbidden: untrusted source")?
        } else {
            if entry["source_digests"][key][ver] != sha(src) {
                return Err("forbidden: untrusted package digest".into());
            }
            src
        };
        if source["package"] != key || source["version"] != ver {
            return Err("invalid: package source mismatch".into());
        }
        let mut manifest = source.get("manifest").cloned().unwrap_or(json!({}));
        if !manifest.is_object() {
            return Err("invalid: package manifest".into());
        }
        manifest["id"] = json!(key);
        manifest["version"] = json!(ver);
        manifest["entrypoint"] = json!("plugin.lua");
        let d =
            Self::package_definition(key, ver, manifest, string(source, "code")?.into(), vec![])?;
        let name = format!("{key}/{ver}");
        if preview {
            if let Ok(old) = self.get("package", &name)
                && old["revision"] != sha(&d)
            {
                return Err("conflict: immutable package".into());
            }
            return Ok(json!({"package":key, "version":ver, "revision":sha(&d)}));
        }
        let p = if let Ok(old) = self.get("package", &name) {
            if old["revision"] != sha(&d) {
                return Err("conflict: immutable package".into());
            }
            old
        } else {
            Self::save_locked(c, "package", &name, Some(""), None, || Ok(d))?
        };
        self.plugin_install_receipt(
            c,
            string(entry, "owner")?,
            &p,
            includes(&entry["plugins"], key),
        )
    }

    pub(super) fn plugin_install_receipt(
        &self,
        c: &Connection,
        owner: &str,
        package: &Value,
        create_instance: bool,
    ) -> R<Value> {
        let key = string(package, "id")?;
        let ver = string(package, "version")?;
        let mut receipt = json!({"package":key,"version":ver,"revision":package["revision"]});
        // Separate permission for the instance. Installing a release alone can
        // neither activate code nor grant the caller access to any of its tools.
        if create_instance && self.check_plugin_owner(owner, key)?.is_none() {
            let instance = json!({"id":key,"package":key,"version":ver,"enabled":false,"owner":owner,"allowed_owners":[owner]});
            let path =
                self.declaration_path(PathBuf::from("plugins").join(key).join("instance.yaml"))?;
            let saved = Self::save_locked(c, "plugin", key, Some(""), Some((&path, None)), || {
                Ok(instance)
            })?;
            receipt["instance"] = plugin_view(&saved, &Value::Null);
        }
        Ok(receipt)
    }

    fn remote_plugin(
        &self,
        c: &Connection,
        entry: &Value,
        args: &Value,
        preview: bool,
    ) -> R<Value> {
        let key = id(string(args, "target")?)?;
        check_scope(entry, "plugins", key)?;
        let patch = &args["desired"];
        let old = self.get("plugin", key)?;
        let mut settings = self.get("settings", key).unwrap_or(json!({}));
        let revision = plugin_view(&old, &settings)["revision"].clone();
        if !preview && revision != args["expected_revision"] {
            return Err("conflict: stale instance".into());
        }
        let package = string(&old, "package")?;
        resources::editable_package(package)?;
        let mut next = old.clone();
        for (field, v) in patch
            .as_object()
            .filter(|m| !m.is_empty())
            .ok_or("invalid: plugin patch")?
        {
            check_scope(entry, "fields", field)?;
            match field.as_str() {
                "enabled" if v.is_boolean() => next["enabled"] = v.clone(),
                "version" => {
                    check_scope(entry, "packages", package)?;
                    id(v.as_str().ok_or("invalid: version")?)?;
                    next["version"] = v.clone();
                }
                "settings" if v.is_object() => {}
                _ => return Err("invalid: plugin change".into()),
            }
        }
        let pkg = self.package_for(&next)?;
        let dir = PathBuf::from("plugins").join(key);
        let summary = || json!({"target":key,"revision":revision,"fields":patch.as_object().unwrap().keys().collect::<Vec<_>>()});
        if let Some(changes) = patch.get("settings") {
            let expected = settings["revision"].as_str().unwrap_or("").to_owned();
            if changes.get("revision").is_some() || changes.get("expected_revision").is_some() {
                return Err("invalid: reserved field".into());
            }
            settings.as_object_mut().unwrap().remove("revision");
            merge(&mut settings, changes);
            oi_workspace::validate_settings(&pkg, &settings)?;
            if preview {
                return Ok(summary());
            }
            let p = self.declaration_path(dir.join("settings.yaml"))?;
            settings = Self::save_locked(
                c,
                "settings",
                key,
                Some(&expected),
                Some((&p, None)),
                || Ok(settings),
            )?;
            next["settings_revision"] = settings["revision"].clone();
        } else if next["enabled"] == true || patch.get("version").is_some() {
            let mut data = settings.clone();
            data.as_object_mut()
                .ok_or("invalid: settings")?
                .remove("revision");
            oi_workspace::validate_settings(&pkg, &data)?;
        }
        if preview {
            return Ok(summary());
        }
        let p = self.declaration_path(dir.join("instance.yaml"))?;
        let saved = Self::save_locked(
            c,
            "plugin",
            key,
            Some(string(&old, "revision")?),
            Some((&p, None)),
            || Ok(next),
        )?;
        if saved["enabled"] == true {
            self.register_instance_tools(&saved, &pkg, &settings, Some(c))?;
        }
        Ok(plugin_view(&saved, &settings))
    }
}
