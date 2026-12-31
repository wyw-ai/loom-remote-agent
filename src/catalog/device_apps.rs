//! A device operator's grant is not an Agent grant. An administrator can
//! delegate installs and updates separately for each enrolled device.
//! This is a ceiling, not a permanent grant over any OI instance or executor.
use super::*;

pub(super) const NAME: &str = "device_apps";

pub(super) fn validate(grants: &Value) -> R<()> {
    validate_rules(grants.get(NAME), false)?;
    validate_rules(grants.get("device_updates"), true)
}

fn validate_rules(devices: Option<&Value>, updates: bool) -> R<()> {
    let Some(devices) = devices else {
        return Ok(());
    };
    for (host, rule) in devices
        .as_object()
        .ok_or("invalid: expected device application grants by Host")?
    {
        id(host)?;
        if rule.as_object().is_none_or(|m| m.len() != 2) {
            return Err("invalid: expected device publisher and packages".into());
        }
        id(string(rule, "publisher")?)?;
        let mut seen = BTreeSet::new();
        for p in rule["packages"]
            .as_array()
            .ok_or("invalid: expected an explicit package list")?
        {
            let selector = p.as_str().ok_or("invalid: package name required")?;
            let name = id(selector.strip_prefix("bundle:").unwrap_or(selector))?;
            if !seen.insert(selector) || name.eq_ignore_ascii_case("oic") {
                return Err("invalid: duplicate or reserved device package".into());
            }
        }
        if updates && seen.is_empty() {
            return Err("invalid: specify the installed packages to delegate".into());
        }
    }
    Ok(())
}

pub(super) fn descriptor(grants: &Value) -> Option<Value> {
    let installs = grants[NAME].as_object().is_some_and(|r| !r.is_empty());
    let updates = grants["device_updates"]
        .as_object()
        .is_some_and(|r| !r.is_empty());
    if (!installs && !updates) || validate(grants).is_err() {
        return None;
    }
    let mut actions = vec![];
    let mut description = String::new();
    if installs {
        actions.extend(["search", "install"]);
        description.push_str("Find trusted software by package name or capability. Search before installing. To install, use the exact returned app selector (bundle:name for a single-entry Bundle) and host. This starts the instance, publishes granted actions and refreshes this Run. Call install alone and only when requested. Continue with the returned tools. ");
    }
    if updates {
        actions.extend(["check_updates", "preview_update", "upgrade", "rollback"]);
        description.push_str("Maintain delegated installed apps and whole Bundles. Start with check_updates without app to list exact selectors, installed versions and available updates. Do not use a display name as a selector. Use preview_update with app (bundle:name for a Bundle), rollback=true only to preview the previous version. Only at the user's request, call upgrade or rollback alone with the returned plan_id. If requires_stop is nonempty, set restart=true only when authorized to restart those instances. Never retry a pending update; check_updates instead.");
    }
    let mut tool = json!({
        "id":NAME,"source":"builtin","direct":true,"requires_approval":false,
        "revision":sha(&json!([3,grants[NAME],grants["device_updates"]])),
        "description":description.trim(),
        "input_schema":{"type":"object","additionalProperties":false,"required":["action"],
          "properties":{
            "action":{"type":"string","enum":actions},
            "host":{"type":"string","description":"Device ID or exact device name. Optional when only one device is delegated.","minLength":1,"maxLength":160},
            "app":{"type":"string","description":"Search keyword for search. For other actions use the exact selector from search or check_updates (bundle:name for a Bundle).","maxLength":135},
            "version":{"type":"string","description":"Optional specific release. Otherwise the newest stable release.","minLength":1,"maxLength":96}
          }}
    });
    if updates {
        let p = &mut tool["input_schema"]["properties"];
        p["rollback"] = json!({"type":"boolean","description":"preview_update only. Preview the previous verified release."});
        p["plan_id"] = json!({"type":"string","description":"The exact plan returned by preview_update.","minLength":1,"maxLength":128});
        p["restart"] = json!({"type":"boolean","description":"Allow the exact instance restarts in the reviewed update plan."});
    }
    Some(tool)
}

impl Catalog {
    /// Device administration changes the calling Run's directory. It must
    /// execute as a top-level Session call, never as an executor child.
    pub(crate) fn direct_only(tool: &Value) -> bool {
        tool["source"] == "builtin"
            && (tool["id"] == NAME
                || tool["id"] == oi_docs::NAME
                || tool["id"]
                    .as_str()
                    .is_some_and(|id| access::NAMES.contains(&id)))
    }

    /// Resolve the official paired instance on use, never during prompt assembly.
    pub(crate) fn device_install_scope(&self, run: &Value) -> R<(String, Value)> {
        let owner = string(run, "owner")?;
        let agent_id = string(run, "agent_id")?;
        let agent = self.get_agent(owner, false, agent_id)?;
        descriptor(&agent["grants"]).ok_or("forbidden: device delegation missing")?;
        let mut pairs = self
            .all("plugin")?
            .into_iter()
            .filter(|p| p["package"] == "internal-tools" && p["enabled"] == true)
            .filter_map(|p| p["id"].as_str().map(str::to_owned))
            .filter(|key| self.device_connection_subject(owner, agent_id, key).is_ok());
        let key = pairs.next().ok_or("no active enrolled OIS connection")?;
        if pairs.next().is_some() {
            return Err("conflict: ambiguous device connection".into());
        }
        Ok((key, agent))
    }

    pub(crate) fn device_toolset_id(&self, connection: &str, name: &str) -> R<String> {
        Ok(resources::scoped(id(connection)?, id(name)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegation_is_explicit_revisioned_and_never_a_wildcard() {
        assert!(descriptor(&json!({"tools":["device_apps"]})).is_none());
        let mut g = json!({"device_apps":{"pc":{"publisher":"lab","packages":[]}}});
        let review = descriptor(&g).unwrap();
        g["device_apps"]["pc"]["packages"] = json!(["editor"]);
        assert_ne!(review["revision"], descriptor(&g).unwrap()["revision"]);
        g["device_apps"]["pc"]["packages"] = json!(["editor", "bundle:editor"]);
        assert!(validate(&g).is_ok());
        for entries in [
            json!(["*"]),
            json!(["a/b"]),
            json!(["bundle:"]),
            json!(["bundle:bundle:x"]),
            json!(["bundle:oic"]),
            json!(["bundle:x", "bundle:x"]),
            json!(["editor", "editor"]),
            json!(["oic"]),
            Value::Null,
        ] {
            g["device_apps"]["pc"]["packages"] = entries;
            assert!(validate(&g).is_err());
            assert!(descriptor(&g).is_none());
        }
    }
}

#[test]
fn updates_are_not_inherited_from_install_grants_or_full_access() {
    let rule = json!({"pc":{"publisher":"lab","packages":["editor","bundle:tools"]}});
    assert!(descriptor(&json!({"mode":"full","tools":["device_apps"]})).is_none());
    let legacy = descriptor(&json!({"device_apps":rule})).unwrap();
    assert_eq!(
        legacy["input_schema"]["properties"]["action"]["enum"],
        json!(["search", "install"])
    );
    let update = descriptor(&json!({"device_updates":rule})).unwrap();
    assert_eq!(
        update["input_schema"]["properties"]["action"]["enum"],
        json!(["check_updates", "preview_update", "upgrade", "rollback"])
    );
    assert_ne!(legacy["revision"], update["revision"]);
    assert_ne!(
        update["revision"],
        descriptor(&json!({"device_apps":rule,"device_updates":rule})).unwrap()["revision"]
    );
    for packages in [
        json!([]),
        json!(["*"]),
        json!(["bundle:"]),
        json!(["bundle:oic"]),
        json!(["editor", "editor"]),
    ] {
        assert!(
            validate(&json!({"device_updates":{"pc":{"publisher":"lab","packages":packages}}}))
                .is_err()
        );
    }
}
