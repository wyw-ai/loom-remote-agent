//! Scoped update operations. Neither search results nor caller arguments can
//! choose a new publisher, change the device policy or publish new grants.
use super::*;
use std::time::Duration;

fn pin(row: &Value) -> Result<Value> {
    let version = s(row, "version")?;
    let sha = s(row, "sha256")?;
    ensure!(
        version != "latest"
            && version.len() <= 96
            && sha.len() == 64
            && sha.bytes().all(|v| v.is_ascii_hexdigit()),
        "invalid device release identity"
    );
    Ok(json!({"version":version,"sha256":sha}))
}

fn installed<'a>(list: &'a Value, name: &str, publisher: &str) -> Result<&'a Value> {
    let bundle = name.strip_prefix("bundle:");
    let field = if bundle.is_some() { "bundles" } else { "apps" };
    let mut rows = list[field]
        .as_array()
        .context("device returned no package inventory")?
        .iter()
        .filter(|row| row["name"] == name);
    let row = rows
        .next()
        .context("package is not installed on this device")?;
    let origin = &row["registry"];
    ensure!(
        rows.next().is_none()
            && row["manageable"] == true
            && origin["publisher"] == publisher
            && origin["package"] == bundle.unwrap_or(name)
            && origin["kind"] == if bundle.is_some() { "bundle" } else { "app" },
        "not an individually delegated package from the selected publisher; update Bundle members together"
    );
    Ok(row)
}

fn newer(
    rows: &[Value],
    device: &Value,
    name: &str,
    current: &Value,
    version: Option<&str>,
) -> Result<Option<Value>> {
    let matches: Vec<_> = rows
        .iter()
        .filter(|row| {
            selector(row) == name
                && ["platform", "arch"]
                    .iter()
                    .all(|k| row[*k] == device[*k] && row[*k].is_string())
        })
        .cloned()
        .collect();
    let item = release(&matches, name, version)?;
    let latest = pin(item)?;
    let next = s(&latest, "version")?;
    let before = s(current, "version")?;
    if before == next {
        ensure!(
            latest == *current,
            "Registry digest changed for the installed version; review the publisher"
        );
        return Ok(None);
    }
    let from = stable(before).context("installed version cannot be ordered automatically")?;
    let to = stable(next).context("choose a stable version")?;
    if from > to {
        ensure!(
            version.is_none(),
            "only the verified previous release is available for rollback"
        );
        return Ok(None);
    }
    Ok(Some(latest))
}

fn baseline(rows: &[Value], device: &Value, name: &str, publisher: &str, current: &Value) -> Value {
    let mut same = rows.iter().filter(|row| {
        trusted(row, publisher, true)
            && selector(row) == name
            && row["version"] == current["version"]
            && ["platform", "arch"]
                .iter()
                .all(|key| row[*key].is_string() && row[*key] == device[*key])
    });
    let matched = same
        .next()
        .is_some_and(|row| row["sha256"] == current["sha256"])
        && same.next().is_none();
    json!({"version":current["version"],"sha256":current["sha256"],"publisher":publisher,"platform":device["platform"],"arch":device["arch"],
        "registry_match":matched,"after_upgrade":if matched {"After a verified upgrade, preview_update with rollback=true targets this exact from release, even when previous is null now."}else{"The exact original release was not confirmed in the Registry. Do not promise rollback."}})
}

fn ready_scope(live: &Value, stops: &Value) -> Result<Value> {
    let rows = live["instances"]
        .as_array()
        .context("device returned no instance inventory")?;
    let mut queue = stops.as_array().context("missing restart scope")?.clone();
    let mut seen = BTreeSet::new();
    let mut ready = std::collections::BTreeMap::new();
    while let Some(id) = queue.pop() {
        let key = id.as_str().context("invalid instance ID")?;
        if !seen.insert(key.to_owned()) {
            continue;
        }
        let mut matching = rows.iter().filter(|r| r["instance_id"] == id);
        let row = matching
            .next()
            .context("affected instance missing; refresh before updating")?;
        ensure!(matching.next().is_none(), "ambiguous instance identity");
        if let Some(children) = row.get("owned_instances") {
            queue.extend(
                children
                    .as_array()
                    .context("invalid owned instances")?
                    .iter()
                    .cloned(),
            );
        }
        if row["ready"] == true {
            ready.insert(
                key.to_owned(),
                json!({"registered":row["registered"]==true,"published":row["published"]==true}),
            );
        }
    }
    Ok(json!(ready))
}

fn restored(required: &Value, live: &Value) -> bool {
    required.as_object().is_some_and(|expected| {
        expected.iter().all(|(id, prior)| {
            let row = &live[id];
            row.is_object()
                && ["registered", "published"]
                    .iter()
                    .all(|key| prior[*key] != true || row[*key] == true)
        })
    })
}

fn impact(review: &Value, preview: &Value) -> Result<Value> {
    let selector = s(review, "app")?;
    let bundle = selector.strip_prefix("bundle:");
    let members = preview["packages"].as_array().context("missing packages")?;
    let stops = preview["requires_stop"]
        .as_array()
        .context("missing restart scope")?;
    ensure!(
        pin(preview)? == review["to"]
            && !members.is_empty()
            && stops
                .iter()
                .all(|i| i.as_str().is_some_and(|v| !v.is_empty()))
            && bundle.map_or(
                members.len() == 1 && members[0]["name"] == selector,
                |b| preview["bundle"] == b
            )
            && members.iter().all(|p| {
                let reg = &p["registry"];
                reg["publisher"] == review["publisher"]
                    && reg["package"] == bundle.unwrap_or(selector)
                    && reg["kind"] == if bundle.is_some() { "bundle" } else { "app" }
                    && reg["version"] == review["to"]["version"]
                    && p["sha256"] == review["to"]["sha256"]
            }),
        "preview does not match the requested update"
    );
    ensure!(
        preview
            .get("busy")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)),
        "device reports busy instances; leave running and check later"
    );
    Ok(
        json!({"requires_stop":stops,"members":members.iter().map(|m|json!({"name":m["name"],"version":m["version"]})).collect::<Vec<_>>()}),
    )
}

struct Target<'a> {
    app: &'a App,
    work: &'a Work,
    conn: &'a str,
    host: &'a str,
    publisher: &'a str,
}

impl Target<'_> {
    async fn device(&self, action: &str, body: &Value) -> Result<Value> {
        agent_device_action(self.app, &self.work.run, self.conn, self.host, action, body).await
    }
    fn previous(&self, row: &Value, scope: &Value) -> Result<Option<Value>> {
        if let Some(prev) = row["update"].get("previous") {
            return pin(prev).map(Some);
        }
        Ok(self
            .app
            .db
            .previous_device_release(s(&self.work.run, "owner")?, scope, &pin(row)?)?)
    }
    async fn dry_run(&self, plan: &Value) -> Result<Value> {
        let body = json!({"name":plan["app"],"version":plan["to"]["version"],"sha256":plan["to"]["sha256"],"dry_run":true});
        let mut affected = impact(plan, &self.device("upgrade_app", &body).await?)?;
        affected["required_instances"] = self.instances(&affected["requires_stop"]).await?;
        Ok(affected)
    }
    async fn instances(&self, stops: &Value) -> Result<Value> {
        if stops.as_array().is_some_and(Vec::is_empty) {
            return Ok(json!({}));
        }
        ready_scope(&self.device("list_instances", &json!({})).await?, stops)
    }

    async fn prepare(
        &self,
        agent: &Value,
        args: &Value,
        device: &Value,
        call_id: &str,
    ) -> Result<Value> {
        let run = &self.work.run;
        let preview = args["action"] == "preview_update";
        let rollback = args["rollback"] == true;
        let mut targets = agent["grants"]["device_updates"][self.host]["packages"]
            .as_array()
            .context("no update delegation")?
            .clone();
        if let Some(name) = args["app"].as_str().filter(|s| !s.is_empty()) {
            targets.retain(|n| n == name);
        }
        if targets.is_empty() || preview && targets.len() != 1 {
            return Ok(
                json!({"status":"app_required","host":self.host,"apps":agent["grants"]["device_updates"][self.host]["packages"],"next":"Use an exact delegated app selector. Bundles use bundle:name."}),
            );
        }
        ensure!(
            !rollback || preview && args["version"].is_null(),
            "rollback chooses the previous release; do not specify a version"
        );
        let list = self.device("list_apps", &json!({})).await?;
        let keyword = if targets.len() == 1 {
            targets[0].as_str().unwrap().trim_start_matches("bundle:")
        } else {
            ""
        };
        let rows = if rollback {
            Vec::new()
        } else {
            packages(
                self.app,
                run,
                self.conn,
                self.host,
                self.publisher,
                keyword,
                true,
            )
            .await?
        };
        let mut items = vec![];
        for target in targets {
            let name = target.as_str().context("invalid delegated package")?;
            let mut plan = json!({"app":name,"host":self.host,"publisher":self.publisher,"instance":self.conn});
            let item = (|| -> Result<Value> {
                let row = installed(&list, name, self.publisher)?;
                let from = pin(row)?;
                let previous = self.previous(row, &plan)?;
                let to = if rollback {
                    let Some(previous) = previous.clone() else {
                        return Ok(
                            json!({"app":name,"status":"no_previous","current":from,"previous":null,
                            "next":"There is no earlier recorded release to restore now. To preview an upgrade and its future rollback baseline, use preview_update without rollback."}),
                        );
                    };
                    Some(previous)
                } else {
                    newer(&rows, device, name, &from, args["version"].as_str())?
                };
                let mut result = json!({"app":name,"status":if to.is_some(){"available"}else{"current"},"current":from,"target":to,"previous":previous,"policy":row["update"]["policy"]});
                // Registry availability can differ from the device's last
                // observation, especially when a rollback holds one digest.
                if row["update"].is_object() {
                    result["device_check"] = json!({
                        "status":row["update"]["status"],
                        "reason":row["update"]["reason"],
                        "checked_at":row["update"]["checked_at"],
                        "latest":row["update"]["latest"],
                    });
                }
                if !rollback && to.is_some() {
                    result["baseline"] = baseline(&rows, device, name, self.publisher, &from);
                }
                Ok(result)
            })();
            let item = match item {
                Ok(v) => v,
                Err(e) => json!({"app":name,"status":"blocked","reason":e.to_string()}),
            };
            if preview && item["status"] == "available" {
                ensure!(item["current"] != item["target"], "already installed");
                plan["from"] = item["current"].clone();
                plan["previous"] = item["previous"].clone();
                if !rollback {
                    plan["baseline"] = item["baseline"].clone();
                }
                plan["to"] = item["target"].clone();
                plan["operation"] = json!(if rollback { "rollback" } else { "upgrade" });
                let affected = self.dry_run(&plan).await?;
                plan["members"] = affected["members"].clone();
                plan["requires_stop"] = affected["requires_stop"].clone();
                plan["required_instances"] = affected["required_instances"].clone();
                plan["plan_id"] = json!(call_id);
                plan["needs_admin"] = json!(self.app.catalog.review_oi(s(run, "owner")?));
                let mut stored = plan.clone();
                stored["agent_id"] = run["agent_id"].clone();
                stored["agent_revision"] = agent["revision"].clone();
                stored["session_id"] = run["session_id"].clone();
                self.app.db.update_call(
                    self.work,
                    "tool_call",
                    call_id,
                    json!({"update_preview":stored}),
                )?;
                plan.as_object_mut().unwrap().remove("instance");
                plan["oi_connection"] = json!(self.conn);
                plan["next"] = json!(
                    "Use operation and plan_id alone in one call. If requires_stop is nonempty, include restart=true only with permission to restart those instances."
                );
                return Ok(plan);
            }
            items.push(item);
        }
        let next = if rollback {
            "No rollback plan issued. Follow the item guidance; do not guess a target version."
        } else {
            "device_check is the device's cached observation. rollback_held pauses automatic updates for that release. Available does not mean installed. Use preview_update with the exact app selector to upgrade. previous refers only to a rollback available NOW. A verified upgrade makes current the new rollback target; check baseline.registry_match."
        };
        Ok(
            json!({"host":self.host,"name":device["name"],"publisher":self.publisher,"items":items,"next":next}),
        )
    }

    async fn verify(&self, plan: &Value) -> Result<bool> {
        let list = self.device("list_apps", &json!({})).await?;
        let row = installed(&list, s(plan, "app")?, self.publisher)?;
        if pin(row)? != plan["to"] {
            return Ok(false);
        }
        let live = self.instances(&plan["requires_stop"]).await?;
        Ok(restored(&plan["required_instances"], &live))
    }

    async fn apply(&self, call: &Value, plan: &Value) -> Result<Value> {
        let run = &self.work.run;
        let owner = s(run, "owner")?;
        let cid = s(call, "id")?;
        let restart = !plan["requires_stop"]
            .as_array()
            .context("missing restart scope")?
            .is_empty();
        ensure!(
            !restart || call["arguments"]["restart"] == true,
            "explicit restart=true required for the previewed instances"
        );
        ensure!(
            call["batch_size"].as_u64().unwrap_or(1) == 1,
            "submit a device update alone"
        );
        if plan["needs_admin"] == true && call["status"] != "approved" {
            self.app.db.update_call(
                self.work,
                "tool_call",
                cid,
                json!({"update_review":plan,"status":"awaiting_approval"}),
            )?;
            return Ok(pending(cid));
        }
        ensure!(
            if plan["needs_admin"] == true {
                call["approval_decision"]["allow"] == true && call["update_review"] == *plan
            } else {
                !self.app.catalog.review_oi(owner)
            },
            "device update approval changed"
        );
        let mut problem = None;
        if call["update_dispatched"] != true {
            let inventory = self.device("list_apps", &json!({})).await?;
            let row = installed(&inventory, s(plan, "app")?, self.publisher)?;
            ensure!(
                pin(row)? == plan["from"],
                "installed release changed; check again"
            );
            if plan["operation"] == "rollback" {
                ensure!(
                    self.previous(row, plan)?.as_ref() == Some(&plan["to"]),
                    "previous release changed; check again"
                );
            }
            let affected = self.dry_run(plan).await?;
            ensure!(
                affected["requires_stop"] == plan["requires_stop"]
                    && affected["members"] == plan["members"]
                    && affected["required_instances"] == plan["required_instances"],
                "affected instances, readiness or packages changed; preview again"
            );
            let (key, agent) = self
                .app
                .catalog
                .device_install_scope(run)
                .map_err(anyhow::Error::msg)?;
            ensure!(
                key == self.conn
                    && agent["revision"] == plan["agent_revision"]
                    && self
                        .app
                        .catalog
                        .authorize(
                            owner,
                            false,
                            s(run, "agent_id")?,
                            "device_apps",
                            &call["directory"]
                        )
                        .is_ok(),
                "device delegation changed"
            );
            ensure!(
                self.app.db.renew(self.work, self.app.cfg.lease_seconds)?,
                "run stopped"
            );
            if self.app.db.begin_device_update(self.work, cid, plan)? {
                let body = json!({"name":plan["app"],"version":plan["to"]["version"],"sha256":plan["to"]["sha256"],"restart":restart});
                match self.device("upgrade_app", &body).await {
                    Ok(v) if v["recovery"]["status"] == "pending" => {
                        // A manager can be ready before its aggregate publication returns.
                        // Inventory alone cannot verify that the original exports are back.
                        return Ok(
                            json!({"status":"verification_pending","host":self.host,"app":plan["app"],
                            "expected":plan["to"],"recovery":v["recovery"],
                            "next":"The version changed. Verify the original instances and publications before reporting success. Do not repeat the update."}),
                        );
                    }
                    Err(e) => problem = Some(e.to_string()),
                    Ok(_) => {}
                }
            }
        }
        for delay in [0, 250, 500, 1000, 2000, 3000, 5000] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if self.verify(plan).await.unwrap_or(false) {
                self.app.db.finish_device_update(owner, cid, plan)?;
                return Ok(
                    json!({"status":"verified","host":self.host,"app":plan["app"],"operation":plan["operation"],
                    "current":plan["to"],"previous":plan["from"],"ready_instances":plan["required_instances"].as_object().unwrap().keys().collect::<Vec<_>>(),"members":plan["members"],
                    "next":"To restore the previous release if requested, call preview_update with rollback=true, then use rollback with the returned plan_id."}),
                );
            }
        }
        Ok(
            json!({"status":"verification_pending","host":self.host,"app":plan["app"],"expected":plan["to"],"required_instances":plan["required_instances"],"reason":problem,
            "next":"Do not repeat the change or claim success. Check the device and installed version with check_updates once it reconnects."}),
        )
    }
}

pub(super) async fn execute(
    app: &App,
    work: &Work,
    call: &Value,
    conn: &str,
    agent: &Value,
) -> Result<Value> {
    let args = &call["arguments"];
    let run = &work.run;
    let rules = &agent["grants"]["device_updates"];
    let apply = matches!(args["action"].as_str(), Some("upgrade" | "rollback"));
    let plan = if apply {
        let preview = app
            .db
            .get(s(run, "owner")?, "tool_call", s(args, "plan_id")?)?;
        let plan = &preview["update_preview"];
        ensure!(
            preview["tool_id"] == "device_apps"
                && preview["status"] == "completed"
                && plan["plan_id"] == args["plan_id"]
                && plan["operation"] == args["action"]
                && plan["instance"] == conn
                && plan["agent_id"] == run["agent_id"]
                && plan["agent_revision"] == agent["revision"]
                && plan["session_id"] == run["session_id"]
                && args["app"].as_str().is_none_or(|a| plan["app"] == a)
                && args["version"]
                    .as_str()
                    .is_none_or(|v| plan["to"]["version"] == v)
                && args["host"].as_str().is_none_or(|h| plan["host"] == h),
            "use the matching preview from this Agent and Session"
        );
        plan.clone()
    } else {
        Value::Null
    };
    let requested = if apply {
        plan["host"].as_str()
    } else {
        args["host"].as_str()
    };
    let list = agent_devices(app, run, conn).await?;
    let candidates: Vec<_> = objects(&list["items"])
        .into_iter()
        .filter(|d| {
            d["host"]
                .as_str()
                .is_some_and(|host| rules.get(host).is_some())
        })
        .collect();
    let matches: Vec<_> = candidates
        .iter()
        .filter(|d| {
            requested.map_or_else(
                || rules.as_object().is_some_and(|o| o.len() == 1),
                |h| {
                    d["host"] == h
                        || d["name"]
                            .as_str()
                            .is_some_and(|n| n.eq_ignore_ascii_case(h))
                },
            )
        })
        .collect();
    let [device] = matches.as_slice() else {
        return Ok(
            json!({"status":"host_required","devices":candidates,"next":"Select one online, delegated device by host ID. Check connection if absent."}),
        );
    };
    let host = s(device, "host")?;
    let publisher = s(&rules[host], "publisher")?;
    let target = Target {
        app,
        work,
        conn,
        host,
        publisher,
    };
    if apply {
        ensure!(
            plan["host"] == host
                && plan["publisher"] == publisher
                && automatic(&rules[host], s(&plan, "app")?),
            "package update delegation missing"
        );
        target.apply(call, &plan).await
    } else {
        target.prepare(agent, args, device, s(call, "id")?).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_choose_exact_trusted_stable_platform_and_never_downgrade() {
        let host = json!({"platform":"windows","arch":"amd64"});
        let mut release = json!({"name":"tools","publisher":"lab","publisher_allowed":true,"kind":"bundle",
            "platform":"windows","arch":"amd64","version":"1.2.10","sha256":"a".repeat(64)});
        assert!(trusted(&release, "lab", true));
        assert!(!eligible(&release, "lab"));
        assert!(!trusted(&release, "different", true));
        let current = json!({"version":"1.2.9","sha256":"b".repeat(64)});
        let mut rows = vec![release.clone()];
        for (field, value) in [
            ("platform", "linux"),
            ("kind", "app"),
            ("arch", "arm64"),
            ("name", "other"),
            ("version", "3.0.0-rc"),
        ] {
            let mut other = release.clone();
            other["version"] = json!("2.0.0");
            other[field] = json!(value);
            rows.push(other);
        }
        let found = newer(&rows, &host, "bundle:tools", &current, None)
            .unwrap()
            .unwrap();
        assert_eq!(found["version"], "1.2.10");
        assert_eq!(
            newer(&rows, &host, "bundle:tools", &found, None).unwrap(),
            None
        );
        release["version"] = json!("1.0.0");
        assert!(
            newer(
                &[release.clone()],
                &host,
                "bundle:tools",
                &current,
                Some("1.0.0")
            )
            .is_err()
        );
        release["version"] = json!("1.2.9");
        assert!(newer(&[release], &host, "bundle:tools", &current, None).is_err());
    }

    #[test]
    fn multi_package_bundle_preserves_member_versions_and_blocks_busy_or_changed_scope() {
        let origin = json!({"kind":"bundle","publisher":"lab","package":"tools","version":"2.0.0"});
        let inventory = json!({"bundles":[{"name":"bundle:tools","registry":origin,"manageable":true}],"apps":[{"name":"editor","registry":origin,"manageable":true}]});
        assert!(installed(&inventory, "bundle:tools", "lab").is_ok());
        assert!(installed(&inventory, "editor", "lab").is_err());
        assert!(installed(&inventory, "bundle:tools", "other").is_err());
        let review = json!({"app":"bundle:tools","publisher":"lab","to":{"version":"2.0.0","sha256":"a".repeat(64)}});
        let mut preview = json!({"version":"2.0.0","sha256":"a".repeat(64),"bundle":"tools","requires_stop":["worker"],"packages":[
            {"name":"editor","version":"1.0.1","registry":origin,"sha256":"a".repeat(64)},
            {"name":"provider","version":"1.0.0","registry":origin,"sha256":"a".repeat(64)}
        ]});
        let result = impact(&review, &preview).unwrap();
        assert_eq!(result["members"][0]["version"], "1.0.1");
        assert_eq!(result["requires_stop"], json!(["worker"]));
        preview["busy"] = json!(["worker"]);
        assert!(impact(&review, &preview).is_err());
        preview["busy"] = json!([]);
        preview["packages"][1]["registry"]["publisher"] = json!("other");
        assert!(impact(&review, &preview).is_err());
    }
}

#[test]
fn baseline_matches_only_the_installed_platform_and_release() {
    let device = json!({"platform":"windows","arch":"amd64"});
    let current = json!({"version":"1.1.0","sha256":"a".repeat(64)});
    let row = json!({"name":"tools","kind":"bundle","version":"1.1.0","publisher":"lab","publisher_allowed":true,"sha256":"a".repeat(64),"platform":"windows","arch":"amd64"});
    let matched =
        |row| baseline(&[row], &device, "bundle:tools", "lab", &current)["registry_match"] == true;
    assert!(matched(row.clone()));
    for (key, value) in [
        ("publisher", json!("other")),
        ("platform", json!("linux")),
        ("arch", json!("arm64")),
        ("kind", json!("app")),
        ("version", json!("2.0.0")),
        ("sha256", json!("b".repeat(64))),
        ("deprecated", json!(true)),
    ] {
        let mut bad = row.clone();
        bad[key] = value;
        assert!(!matched(bad));
    }
}
#[test]
fn managed_children_must_recover_their_original_publication_and_readiness() {
    let initial = json!({"instances":[
        {"instance_id":"manager","owned_instances":["worker","stopped"],"ready":true,"registered":true,"published":true},
        {"instance_id":"worker","ready":true,"registered":true,"published":true,"owned_instances":["helper"]},
        {"instance_id":"helper","ready":true,"registered":false,"published":false},
        {"instance_id":"stopped","ready":false},
        {"instance_id":"unrelated","ready":true}
    ]});
    let scope = |v: &Value| ready_scope(v, &json!(["manager"])).unwrap();
    let expected = scope(&initial);
    assert_eq!(expected.as_object().unwrap().len(), 3);
    assert!(restored(&expected, &expected));
    for key in ["ready", "registered", "published"] {
        let mut lagging = initial.clone();
        lagging["instances"][1][key] = json!(false);
        assert!(!restored(&expected, &scope(&lagging)));
    }
    let mut missing = initial.clone();
    missing["instances"][0]["owned_instances"] = json!([]);
    assert!(!restored(&expected, &scope(&missing)));
    let mut added = initial.clone();
    added["instances"][3]["ready"] = json!(true);
    assert_ne!(expected, scope(&added));
    assert!(restored(&expected, &scope(&added)));
}
