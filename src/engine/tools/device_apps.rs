//! Agent-side Registry installation. Resolve the target and pinned artifact on
//! the server. Models supply neither credentials nor an instance or grant.
use super::*;
use crate::api::oi_connect::{agent_device_action, agent_devices};
use anyhow::ensure;
use std::collections::BTreeSet;

mod updates;

fn stable(version: &str) -> Option<[u64; 3]> {
    let parts = version
        .split('.')
        .map(|part| {
            if part.bytes().all(|c| c.is_ascii_digit()) && (part == "0" || !part.starts_with('0')) {
                part.parse().ok()
            } else {
                None
            }
        })
        .collect::<Option<Vec<_>>>()?;
    parts.try_into().ok()
}

fn eligible(row: &Value, publisher: &str) -> bool {
    trusted(row, publisher, false)
}

fn trusted(row: &Value, publisher: &str, updating: bool) -> bool {
    let valid = |field: &str| {
        row[field].as_str().is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.as_bytes()[0].is_ascii_alphanumeric()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && !s.eq_ignore_ascii_case("oic")
        })
    };
    (row["kind"] == "app" || row["kind"] == "bundle" && (updating || valid("entry_app")))
        && valid("name")
        && row["publisher_allowed"] == true
        && row["publisher"] == publisher
        && row["deprecated"] != true
        && row["version"]
            .as_str()
            .is_some_and(|v| !v.is_empty() && v.len() <= 96 && v != "latest")
        && row["sha256"]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn selector(row: &Value) -> String {
    let name = row["name"].as_str().unwrap_or_default();
    if row["kind"] == "bundle" {
        format!("bundle:{name}")
    } else {
        name.to_owned()
    }
}

fn entry(artifact: &Value) -> Result<&str> {
    s(
        artifact,
        if artifact["kind"] == "bundle" {
            "entry_app"
        } else {
            "name"
        },
    )
}

fn release<'a>(rows: &'a [Value], name: &str, version: Option<&str>) -> Result<&'a Value> {
    ensure!(!name.is_empty(), "specify an exact package name");
    let mut matched: Vec<_> = rows
        .iter()
        .filter(|p| {
            selector(p).eq_ignore_ascii_case(name)
                && match version {
                    Some(v) => p["version"] == v,
                    None => p["version"].as_str().and_then(stable).is_some(),
                }
        })
        .collect();
    matched.sort_by_key(|r| std::cmp::Reverse(r["version"].as_str().and_then(stable)));
    let r = *matched
        .first()
        .context("No matching trusted release. Search for exact package and version.")?;
    ensure!(
        !matched.iter().any(|x| x["name"] != r["name"]
            || (x["version"] == r["version"]
                && (x["sha256"] != r["sha256"] || x["entry_app"] != r["entry_app"]))),
        "ambiguous Registry release"
    );
    Ok(r)
}

async fn packages(
    app: &App,
    run: &Value,
    conn: &str,
    host: &str,
    publisher: &str,
    keyword: &str,
    updating: bool,
) -> Result<Vec<Value>> {
    let mut cursor = String::new();
    let mut matches = Vec::new();
    for _ in 0..16 {
        let data = agent_device_action(
            app,
            run,
            conn,
            host,
            "search_packages",
            &json!({"keyword":keyword,"limit":100,"cursor":cursor}),
        )
        .await?;
        matches.extend(objects(&data["items"]).into_iter().filter(|p| {
            if updating {
                trusted(p, publisher, true)
            } else {
                eligible(p, publisher)
            }
        }));
        let Some(next) = data["next_cursor"].as_str().filter(|s| !s.is_empty()) else {
            return Ok(matches);
        };
        ensure!(next != cursor, "Registry cursor did not advance");
        cursor = next.to_owned();
    }
    bail!("too many Registry results; narrow the package name")
}

fn check_release(receipt: &Value, artifact: &Value) -> Result<Value> {
    let [p] = receipt["packages"]
        .as_array()
        .context("missing package")?
        .as_slice()
    else {
        bail!("expected one Registry package")
    };
    let [i] = receipt["instances"]
        .as_array()
        .context("missing instance")?
        .as_slice()
    else {
        bail!("expected one new instance")
    };
    let name = entry(artifact)?;
    let package = s(artifact, "name")?;
    let registry = &p["registry"];
    let bundle = artifact["kind"] == "bundle";
    ensure!(
        p["name"] == name
            && registry["kind"] == if bundle { "bundle" } else { "app" }
            && (!bundle || (receipt["bundle"] == package && i["instance_id"] == name))
            && registry["package"] == package
            && registry["publisher"] == artifact["publisher"]
            && registry["version"] == artifact["version"]
            && receipt["version"] == artifact["version"]
            && receipt["sha256"] == artifact["sha256"]
            && p["sha256"] == artifact["sha256"]
            && (bundle || p["version"] == artifact["version"])
            && p["version"]
                .as_str()
                .is_some_and(|v| !v.is_empty() && v.len() <= 96)
            && i["package"] == name
            && i["name"] == name
            && i["exports"]["instance_ref"].is_string(),
        "device plan does not match the selected Registry artifact or instance"
    );
    let actions = i["exports"]["actions"]
        .as_array()
        .context("missing approved action set")?;
    let mut seen = BTreeSet::new();
    ensure!(
        !actions.is_empty()
            && actions.iter().all(
                |a| a.as_str().is_some_and(|v| !v.is_empty() && seen.insert(v))
                    && p["actions"].as_array().is_some_and(|all| all.contains(a))
            ),
        "invalid publication scope"
    );
    // A Bundle pins its own version and digest. The entry App can have a
    // different version, which must remain identical across plan and commit.
    Ok(json!({"name":name,"package":name,"version":p["version"],"exports":i["exports"]}))
}

fn automatic(rule: &Value, name: &str) -> bool {
    rule["packages"]
        .as_array()
        .is_some_and(|l| l.iter().any(|x| x == name))
}

// Discovery never creates plans. Do not turn directory access into software-management access.
fn unavailable(operator: bool, delegated: bool) -> Value {
    let (status, next) = if !operator {
        (
            "device_management_unavailable",
            "No device installation channel on this connection. This only limits installation. Check the intended target's visible capabilities and actions before concluding what is possible. Do not infer absence or request secrets.",
        )
    } else if !delegated {
        (
            "delegation_required",
            "This Agent has no installation delegation for this channel. Existing action grants are independent. If installation is necessary, the administrator can delegate the host and publisher under My Devices.",
        )
    } else {
        (
            "connection_unavailable",
            "Check the enrolled OIS connection, host availability, management authorization and trusted package source. Do not guess another host or repeat an installation.",
        )
    };
    json!({"status":status, "next":next})
}

pub(super) async fn discovery(app: &App, work: &Work, call: &Value, query: &str) -> Value {
    let run = &work.run;
    let operator = [
        "LOOM_OI_DEVICE_ISSUER",
        "LOOM_OI_LOCAL_URL",
        "LOOM_OI_LOCAL_INSTANCE_ID",
    ]
    .iter()
    .all(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
    let delegated = run["context_branch"].is_null()
        && call["parent_id"].is_null()
        && app
            .catalog
            .authorize(
                run["owner"].as_str().unwrap_or_default(),
                false,
                run["agent_id"].as_str().unwrap_or_default(),
                "device_apps",
                &call["directory"],
            )
            .is_ok();
    if !operator || !delegated {
        return unavailable(operator, delegated);
    }
    let Ok((conn, agent)) = app.catalog.device_install_scope(run) else {
        return unavailable(true, true);
    };
    // Bound response time independently from the device transport. Discovery
    // is read only, so a late result cannot mutate the Session or the device.
    if call["arguments"]["connection"]
        .as_str()
        .is_some_and(|c| c != conn)
    {
        return json!({"status":"no_eligible_device","next":"No installation channel on the requested connection. Keep this target."});
    }
    let args =
        json!({"action":"search","app":query,"host":call["arguments"]["host"],"exact_host":true});
    let inventory = prepare(app, work, &args, &conn, &agent);
    match tokio::time::timeout(std::time::Duration::from_secs(8), inventory).await {
        Ok(Ok(value)) => value,
        _ => unavailable(true, true),
    }
}

async fn prepare(app: &App, work: &Work, args: &Value, conn: &str, agent: &Value) -> Result<Value> {
    let search = args["action"] == "search";
    ensure!(
        search || args["action"] == "install",
        "unknown device action"
    );
    let rules = &agent["grants"]["device_apps"];
    let devices = agent_devices(app, &work.run, conn).await?;
    let mut candidates = vec![];
    for d in objects(&devices["items"]) {
        let Some(host) = d["host"].as_str() else {
            continue;
        };
        if rules.get(host).is_none() {
            continue;
        }
        candidates.push(json!({"host":host,"name":d["name"],"publisher":rules[host]["publisher"]}))
    }
    let target = args["host"].as_str();
    // An offline device must not make a different one the implicit target.
    let only_grant = rules.as_object().is_some_and(|m| m.len() == 1);
    let matched: Vec<_> = candidates
        .iter()
        .filter(|d| {
            target.map_or(only_grant, |h| {
                d["host"] == h
                    || (args["exact_host"] != true
                        && d["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(h)))
            })
        })
        .collect();
    let [d] = matched.as_slice() else {
        return Ok(
            if candidates.is_empty() || (target.is_some() && args["exact_host"] == true) {
                json!({"status":"no_eligible_device","installed":false,"next":"No online delegated host. Check device enrollment and local management settings."})
            } else {
                json!({"status":"host_required","installed":false,"devices":candidates,"next":"Use device_apps.search with the exact delegated host. Do not guess a device."})
            },
        );
    };
    let host = s(d, "host")?;
    let rule = &rules[host];
    let publisher = s(rule, "publisher")?;
    let query = args["app"].as_str().unwrap_or("").trim();
    let rows = packages(
        app,
        &work.run,
        conn,
        host,
        publisher,
        &query
            .strip_prefix("bundle:")
            .unwrap_or(query)
            .to_ascii_lowercase(),
        false,
    )
    .await?;
    if search {
        let items: Vec<_> = rows
            .iter()
            .take(30)
            .map(|r| {
                let name = selector(r);
                let capabilities: Vec<_> = r["capabilities"].as_array().into_iter().flatten()
                    .filter_map(Value::as_str).filter(|v| v.len() <= 128).take(12).collect();
                json!({"app":name,"kind":r["kind"],"entry_app":r["entry_app"],"version":r["version"],
                    "capabilities":capabilities,"requires_admin":!automatic(rule,&name)})
            })
            .collect();
        let (status, next) = if items.is_empty() {
            (
                "no_matching_release",
                "No matching release from this trusted source. Use remote_agent_inspect resource=capability view=discover to review the intended target's existing actions and approval boundaries. Only ask for missing permissions actually needed.",
            )
        } else {
            (
                "installable",
                "Trusted source already searched. For an authorized installation call device_apps alone with action=install, the returned app selector and host. No second search is needed. Use the refreshed tools in this Run.",
            )
        };
        let mut response = json!({"status":status,"device":d,"releases":items,"truncated":rows.len()>30,"next":next});
        if items.is_empty() {
            let session = app.db.get(
                s(&work.run, "owner")?,
                "session",
                s(&work.run, "session_id")?,
            )?;
            if let Ok(visible) = app.catalog.visible_on_host(&work.run, &session, conn, host) {
                response["visible"] = visible;
            }
        }
        return Ok(response);
    }
    let r = release(&rows, query, args["version"].as_str())?;
    let name = s(r, "name")?;
    let source = format!("{}/{publisher}/{name}", s(r, "kind")?);
    let entry_name = entry(r)?;
    let plan = agent_device_action(
        app,
        &work.run,
        conn,
        host,
        "plan_install",
        &json!({
        "source":source,"version":r["version"],"sha256":r["sha256"],
        "instance":{"name":entry_name}}),
    )
    .await?;
    let instance = check_release(&plan, r)?;
    let instance_ref = s(&instance["exports"], "instance_ref")?;
    Ok(
        json!({"host":host,"channel":host,"instance":conn,"instance_ref":instance_ref,
        "plan_id":plan["plan_id"],"packages":[{"kind":r["kind"],"name":name,"entry_app":r["entry_app"],"version":r["version"],"source":source,"sha256":r["sha256"],"publisher":publisher}],
        "instances":[instance],"agent_id":agent["id"],"agent_revision":agent["revision"],
        "session_id":work.run["session_id"],"needs_admin":!automatic(rule,&selector(r))}),
    )
}

fn validated_selection(
    app: &App,
    work: &Work,
    call: &Value,
    review: &Value,
    session: &Value,
    result: &Value,
) -> Result<(Value, Value)> {
    let artifact = &review["packages"][0];
    let instance = check_release(result, artifact)?;
    ensure!(
        instance == review["instances"][0]
            && result["plan_id"] == review["plan_id"]
            && result["installed"] == true
            // The delegated grant is committed with the Session below.
            && matches!(result["refresh"].as_str(), Some("available" | "ready")),
        "installation returned but the authorized publication has not been verified"
    );
    let run = &work.run;
    let (_, selection, refresh, selected) = app
        .catalog
        .preview_device_install(run, session, review, &objects(&call["directory"]))
        .map_err(anyhow::Error::msg)?;
    let actions = instance["exports"]["actions"]
        .as_array()
        .context("missing approved actions")?;
    let mut names = Vec::new();
    let mut actual = BTreeSet::new();
    let mut revision = None;
    for t in selected
        .as_array()
        .context("invalid selected tools")?
        .iter()
        .filter(|t| {
            t["binding"]["instance_ref"] == review["instance_ref"]
                && t["instance"] == review["instance"]
        })
    {
        let b = &t["binding"];
        let action = s(&b["source"], "action")?;
        ensure!(
            t["source"] == "oi"
                && t["instance"] == review["instance"]
                && b["host"] == review["host"]
                && b["source"]["channel"] == review["channel"]
                && b["source"]["app"] == instance["name"]
                && b["device_app"]["publisher"] == artifact["publisher"]
                && b["device_app"]["package"] == instance["package"]
                && actions.iter().any(|a| a == action)
                && actual.insert(action),
            "live instance binding differs from the approved device"
        );
        let expected = s(b, "expected_revision")?;
        ensure!(
            revision.replace(expected).is_none_or(|r| r == expected),
            "mixed instance revisions"
        );
        names.push(json!({"action":action,"name":s(t,"model_name")?, "target":s(t,"target")?}));
    }
    ensure!(
        actual.len() == actions.len(),
        "not all approved actions are available in this Run"
    );
    let receipt = json!({"installed":true,"host":review["host"],"app":selector(artifact),"entry_app":instance["name"],"version":artifact["version"],
        "instance_ref":review["instance_ref"],"instance_revision":revision,"refresh":refresh,"tools":names,
        "next":"Selected in this Run. Continue with the displayed functions and target. For missing signatures search_tools once by App or exact operation. Use tools.call inside code_exec only for non-direct results when code_exec is offered."});
    Ok((selection, receipt))
}

pub(super) async fn execute(app: &App, work: &Work, call: &Value) -> Result<Value> {
    let run = &work.run;
    let cid = s(call, "id")?;
    ensure!(
        call["entry"] == "direct"
            && call["parent_id"].is_null()
            && !run["context_branch"].is_object(),
        "device administration must be a direct Session call"
    );
    let owner = s(run, "owner")?;
    let agent_id = s(run, "agent_id")?;
    let sid = s(run, "session_id")?;
    let (conn, agent) = app
        .catalog
        .device_install_scope(run)
        .map_err(anyhow::Error::msg)?;
    if matches!(
        call["arguments"]["action"].as_str(),
        Some("check_updates" | "preview_update" | "upgrade" | "rollback")
    ) {
        return updates::execute(app, work, call, &conn, &agent).await;
    }
    let session = app.db.get(owner, "session", sid)?;
    if call["arguments"]["action"] == "install"
        && crate::catalog::Catalog::fixed_access(run, &session)
    {
        bail!(
            "This Session has a fixed selection. Install in a Session following Agent defaults, then select the new actions here."
        );
    }
    let review = if call["install_review"].is_object() {
        call["install_review"].clone()
    } else {
        if call["arguments"]["action"] == "install" {
            ensure!(
                call["batch_size"].as_u64().unwrap_or(1) == 1,
                "call install alone, then use the published tools"
            );
        }
        let planned = prepare(app, work, &call["arguments"], &conn, &agent).await?;
        if !planned["plan_id"].is_string() {
            return Ok(planned);
        }
        let mut patch = json!({"install_review":planned});
        let wait = planned["needs_admin"] == true;
        if wait {
            patch["status"] = json!("awaiting_approval")
        }
        app.db.update_call(work, "tool_call", cid, patch)?;
        if wait {
            return Ok(pending(cid));
        }
        planned
    };
    let host = s(&review, "host")?;
    let artifact = &review["packages"][0];
    let (current, now) = app
        .catalog
        .device_install_scope(run)
        .map_err(anyhow::Error::msg)?;
    let rule = &now["grants"]["device_apps"][host];
    ensure!(
        current == conn
            && review["instance"] == conn
            && review["session_id"] == sid
            && review["agent_id"] == agent_id
            && now["revision"] == review["agent_revision"]
            && rule["publisher"] == artifact["publisher"]
            && app
                .catalog
                .authorize(owner, false, agent_id, "device_apps", &call["directory"])
                .is_ok(),
        "device delegation changed during installation review"
    );
    ensure!(
        if review["needs_admin"] == true {
            call["status"] == "approved" && call["approval_decision"]["allow"] == true
        } else {
            automatic(rule, &selector(artifact))
        },
        "installation requires admin approval"
    );
    ensure!(
        app.db.renew(work, app.cfg.lease_seconds)?,
        "run is no longer active"
    );
    // Never construct a replacement plan after approval or recovery. OIC
    // recognizes the persisted plan ID and returns its original receipt.
    let installed = agent_device_action(
        app,
        run,
        &conn,
        host,
        "install_app",
        &json!({"plan_id":review["plan_id"]}),
    )
    .await?;
    let admission = validated_selection(app, work, call, &review, &session, &installed).and_then(
        |(selection, receipt)| {
            let saved = app
                .db
                .commit_device_install(work, cid, &session, &selection, receipt)?;
            Ok(result_of(&saved))
        },
    );
    match admission {
        Ok(receipt) => Ok(receipt),
        Err(err) => Ok(
            json!({"installed":installed["installed"],"app":selector(artifact),"selected":false,
            "reason":err.to_string(),"next":"Do not repeat installation. Check publication and permission before using this app."}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_is_pinned_to_exact_package_publisher_build_and_version() {
        let item = json!({"name":"viewer","kind":"app","publisher_allowed":true,"publisher":"lab","version":"1.0.2","sha256":"a".repeat(64)});
        assert!(eligible(&item, "lab"));
        assert!(!eligible(&item, "other"));
        let mut next = item.clone();
        next["version"] = json!("1.0.12");
        let mut rc = item.clone();
        rc["version"] = json!("2.0.0-rc");
        let mut rows = vec![next.clone(), item, rc];
        assert_eq!(release(&rows, "Viewer", None).unwrap()["version"], "1.0.12");
        assert_eq!(
            release(&rows, "viewer", Some("1.0.2")).unwrap()["version"],
            "1.0.2"
        );
        assert!(release(&rows, "view", None).is_err());
        next["sha256"] = json!("b".repeat(64));
        rows.push(next);
        assert!(release(&rows, "viewer", None).is_err());
    }

    #[test]
    fn installation_diagnostics_never_invent_candidates() {
        for (operator, delegated, expected) in [
            (false, false, "device_management_unavailable"),
            (false, true, "device_management_unavailable"),
            (true, false, "delegation_required"),
            (true, true, "connection_unavailable"),
        ] {
            let state = unavailable(operator, delegated);
            assert_eq!(state["status"], expected);
            assert!(!state["next"].as_str().unwrap().is_empty());
            assert!(state.get("releases").is_none());
        }
    }

    #[test]
    fn delegated_bundle_pins_one_entry_and_requires_separate_authorization() {
        let bundle = json!({"name":"base","kind":"bundle","publisher":"lab","publisher_allowed":true,
            "entry_app":"viewer","version":"1.0.2","sha256":"a".repeat(64)});
        assert!(eligible(&bundle, "lab"));
        assert!(!automatic(
            &json!({"packages":["base","viewer"]}),
            &selector(&bundle)
        ));
        assert!(automatic(
            &json!({"packages":["bundle:base"]}),
            &selector(&bundle)
        ));
        for (field, bad) in [
            ("entry_app", Value::Null),
            ("entry_app", json!("oic")),
            ("publisher_allowed", json!(false)),
            ("deprecated", json!(true)),
        ] {
            let mut row = bundle.clone();
            row[field] = bad;
            assert!(!eligible(&row, "lab"), "{field}");
        }
        let mut app = bundle.clone();
        app["kind"] = json!("app");
        let rows = [app, bundle.clone()];
        assert_eq!(release(&rows, "base", None).unwrap()["kind"], "app");
        assert_eq!(release(&rows, "bundle:base", None).unwrap(), &bundle);
        let receipt = json!({"bundle":"base","version":"1.0.2","sha256":bundle["sha256"],
            "packages":[{"name":"viewer","version":"2.1.7","sha256":bundle["sha256"],"actions":["read"],
                "registry":{"package":"base","kind":"bundle","version":"1.0.2","publisher":"lab"}}],
            "instances":[{"instance_id":"viewer","name":"viewer","package":"viewer",
                "exports":{"instance_ref":"device-viewer","actions":["read"]}}]});
        assert_eq!(check_release(&receipt, &bundle).unwrap()["name"], "viewer");
        for (path, bad) in [
            ("/packages/0/version", json!("")),
            ("/packages/0/registry/kind", json!("app")),
            ("/packages/0/registry/package", json!("viewer")),
            ("/packages/0/sha256", json!("b".repeat(64))),
            ("/bundle", json!("other")),
            ("/instances/0/instance_id", json!("other")),
            ("/instances/0/exports/actions", json!(["write"])),
            ("/instances", json!([receipt["instances"][0], {}])),
            ("/packages", json!([receipt["packages"][0], {}])),
        ] {
            let mut damaged = receipt.clone();
            *damaged.pointer_mut(path).unwrap() = bad;
            assert!(check_release(&damaged, &bundle).is_err(), "{path}");
        }
    }

    #[test]
    fn publication_requires_exact_registry_origin_and_static_actions() {
        let item =
            json!({"name":"viewer","version":"1.0.2","sha256":"a".repeat(64),"publisher":"lab"});
        let mut package = item.clone();
        package["registry"] =
            json!({"package":"viewer","kind":"app","version":"1.0.2","publisher":"lab"});
        package["actions"] = json!(["read", "preview"]);
        let receipt = json!({"version":item["version"],"sha256":item["sha256"],"packages":[package],"instances":[
            {"name":"viewer","package":"viewer","exports":{"instance_ref":"device-viewer","actions":["preview"]}}]});
        check_release(&receipt, &item).unwrap();
        for (path, bad) in [
            ("/packages/0/registry/publisher", json!("other")),
            ("/packages/0/sha256", json!("b".repeat(64))),
            ("/instances/0/name", json!("other")),
            ("/instances/0/exports/actions", json!(["install"])),
            ("/instances/0/exports/actions", json!(["read", "read"])),
            ("/instances/0/exports/actions", json!([])),
        ] {
            let mut damaged = receipt.clone();
            *damaged.pointer_mut(path).unwrap() = bad;
            assert!(check_release(&damaged, &item).is_err(), "{path}");
        }
    }
}
