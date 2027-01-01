use super::*;

// An empty live catalog can coexist with a healthy trusted package source.
// Do not ask the operator to repair a pairing when discovery has a next step.
fn with_installation(mut result: Value, mut installation: Value) -> Value {
    if matches!(
        installation["status"].as_str(),
        Some("installable" | "host_required")
    ) && let Some(catalog) = result.as_object_mut()
    {
        catalog.remove("next");
    }
    if installation["status"] == "no_matching_release" && installation["visible"].is_object() {
        // A package miss on an identified device must not suggest actions on
        // other devices, even when the initial query did not pin a host.
        if let Some(entry) = installation
            .as_object_mut()
            .and_then(|o| o.remove("visible"))
        {
            result["visible"] = entry;
        }
    }
    result["installation"] = installation;
    result
}

fn behavior_receipt(mut decision: Value) -> Value {
    decision.as_object_mut().unwrap().remove("id");
    decision["next"] = json!(
        if decision["pending"] == true && decision["request_id"].is_null() {
            "Already requested in another conversation. Wait for that decision, do not ask again here."
        } else if decision["pending"] == true {
            "Ask the user briefly now, mentioning that approval persists across sessions, and end the turn. Wait for their answer. Do not perform it yet."
        } else if decision["decision"] == "deny" {
            "Declined this time. Stop here. Do not ask again now."
        } else if decision["status"] == "ban" {
            "Saved across conversations. Do not perform or propose this behavior."
        } else if decision["status"] == "allow" {
            "Behavior allowed persistently across conversations. No future behavior approval required. Continue the task, respecting tool permissions."
        } else {
            "Rule updated across conversations."
        }
    );
    decision
}
pub(super) fn handles(id: &str, args: &Value) -> bool {
    id == "remote_agent.access"
        || id == "remote_agent.inspect"
            && args["resource"] == "capability"
            && (args["target"].is_null() || args["target"] == "self")
            && (args["view"].is_null()
                || matches!(args["view"].as_str(), Some("access" | "discover")))
}
pub(super) async fn execute(app: &App, w: &Work, call: &Value) -> Result<Value> {
    let run = &w.run;
    let cid = s(call, "id")?;
    if call["tool_id"] == "remote_agent.inspect" {
        if call["arguments"]["view"] == "access" {
            let session = app
                .db
                .get(s(run, "owner")?, "session", s(run, "session_id")?)?;
            if run["context_branch"].is_object() {
                return Ok(app
                    .catalog
                    .discover_capabilities(run, &session, &call["arguments"])
                    .map_err(anyhow::Error::msg)?);
            }
            let fixed = crate::catalog::Catalog::fixed_access(run, &session);
            let mut ledger =
                app.db
                    .scoped_access_rows(s(run, "owner")?, s(run, "agent_id")?, fixed)?;
            let pending = app.db.reply_context(run)?.pending;
            if let Some(items) = ledger["items"].as_array_mut() {
                let query = call["arguments"]["query"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase();
                items.retain(|r| {
                    query.is_empty()
                        || [&r["ref"], &r["name"], &r["actions"][0]].iter().any(|v| {
                            v.as_str()
                                .is_some_and(|s| s.to_lowercase().contains(&query))
                        })
                });
                for item in items {
                    item.as_object_mut().unwrap().remove("id");
                    if !pending
                        .iter()
                        .any(|p| p["request_id"] == item["request_id"])
                    {
                        item.as_object_mut().unwrap().remove("reason");
                        item.as_object_mut().unwrap().remove("request_id");
                    }
                }
            }
            return Ok(ledger);
        }
        let query = call["arguments"]["query"].as_str().unwrap_or("").trim();
        let session = app
            .db
            .get(s(run, "owner")?, "session", s(run, "session_id")?)?;
        let mut result = app
            .catalog
            .discover_capabilities(run, &session, &call["arguments"])
            .map_err(anyhow::Error::msg)?;
        if !query.is_empty()
            && let Some(docs) =
                oi_docs::suggest(app, run, &objects(&call["directory"]), &call["arguments"])
        {
            if docs["next"].is_string() && result["status"] == "no_visible_capabilities" {
                result["next"] = docs["next"].clone();
            }
            result["documentation"] = docs;
        }
        if crate::catalog::Catalog::fixed_access(run, &session) {
            result["scope"] = json!(
                "This Session has a fixed selection of external actions. Only selected external actions can run here. Refresh can reload selected bindings but cannot expand the selection."
            );
            return Ok(result);
        }
        // A host label is a hint for the next discovery only. Never start a
        // device search against it or replace it with the suggested ID.
        if result["status"] == "no_visible_target" && result["reason"].is_string() {
            return Ok(result);
        }
        if result["status"] == "no_matching_capability"
            && result["visible"]["items"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
        {
            return Ok(result);
        }
        if result["items"].as_array().is_some_and(Vec::is_empty) {
            return Ok(with_installation(
                result,
                device_apps::discovery(app, w, call, query).await,
            ));
        }
        return Ok(result);
    }
    let session = app
        .db
        .get(s(run, "owner")?, "session", s(run, "session_id")?)?;
    let args = &call["arguments"];
    if run["context_branch"].is_object() || call["entry"] != "direct" {
        bail!("call access alone in the original session")
    }
    if call["batch_size"].as_u64().unwrap_or(1) > 1 {
        // A read-only confirmation cannot change the selection under its siblings.
        // Keep actual grants, behavior changes and approvals serialized.
        if args["operation"].as_str().unwrap_or("acquire") == "acquire"
            && args.get("description").is_none()
            && args.get("request_id").is_none()
            && !crate::catalog::Catalog::local_access(args)
            && !crate::catalog::Catalog::fixed_access(run, &session)
            && let Ok((_, _, receipt)) = app.catalog.access_plan(run, &session, call)
            && receipt["unchanged"] == true
        {
            return Ok(receipt);
        }
        bail!("call access alone in the original session")
    }
    if args["description"].is_string() {
        return Ok(behavior_receipt(app.db.behavior_action(run, args, cid)?));
    }
    if crate::catalog::Catalog::fixed_access(run, &session)
        && !args["request_id"].is_string()
        && !crate::catalog::Catalog::local_access(args)
    {
        bail!("fixed external selection: only builtin and admin permissions can change here")
    }
    let op = args["operation"].as_str().unwrap_or("acquire");
    let mut effective = call.clone();
    if op != "acquire" {
        let mut decision = app.db.channel_decision(run, args, cid)?;
        if decision["kind"] == "behavior" {
            return Ok(behavior_receipt(decision));
        }
        decision.as_object_mut().unwrap().remove("id");
        if op != "allow" {
            decision["next"] = json!(if op == "deny" {
                "Declined this time. Stop. Do not ask again now."
            } else if op == "ban" {
                "Tool banned. Do not use it or request it."
            } else {
                "Prohibition lifted. Tool remains ask."
            });
            return Ok(decision);
        }
        effective["arguments"] = json!({"ref":decision["ref"],"actions":decision["actions"]});
    }
    let args = &effective["arguments"];
    let local = crate::catalog::Catalog::local_access(args);
    let (review, selection, receipt) = if local {
        let review = app
            .catalog
            .local_tool_review(run, args)
            .map_err(anyhow::Error::msg)?;
        (
            review,
            Value::Null,
            json!({"status":"allow","ref":args["ref"],"actions":args["actions"],"next":"Permission saved. Use the corresponding tool. New built-ins load on the next run."}),
        )
    } else {
        app.catalog
            .access_plan(run, &session, &effective)
            .map_err(anyhow::Error::msg)?
    };
    if call["access_review"].is_object() && call["access_review"] != review {
        bail!("Access request expired because the target or permission changed")
    }
    if receipt["unchanged"] == true || receipt["status"] == "choose_one" {
        return Ok(receipt);
    }
    if review["needs_admin"] == true {
        // A timer or a review cannot answer a conversation's question. Do
        // not park the Session in admin approval in front of the real reply.
        let reply = app.db.reply_context(run)?;
        if call["status"] != "approved" && reply.waiting_for_reply {
            return Ok(json!({"status":"ask", "pending":true, "changed":false,
                "next":"A decision is already pending in the original conversation. End this turn. Do not ask again, decide, or schedule a retry."}));
        }
        if call["status"] != "approved" && reply.has_input {
            let mut row = app.db.request_tool(run, &review)?;
            row.as_object_mut().unwrap().remove("id");
            row["next"] = json!(if row["pending"] != true {
                "Permissions changed. Inspect the current status before proceeding."
            } else if row["request_id"].is_null() {
                "Already requested elsewhere. Do not ask again here."
            } else {
                "Ask the user in this conversation now. Briefly name the tool, its purpose and that access persists until revoked. Use the chat send tool when present, then end this turn. No dashboard, IDs or approval form. Wait for a later explicit reply before calling remote_agent_access with request_id and operation allow, deny or ban."
            });
            return Ok(row);
        }
        if call["status"] != "approved" {
            app.db.update_call(
                w,
                "tool_call",
                cid,
                json!({"status":"awaiting_approval","access_review":review}),
            )?;
            return Ok(pending(cid));
        }
        if call["approval_decision"]["allow"] != true || call["access_review"] != review {
            bail!("The requested tool has not been approved")
        }
        app.db.approve_inline(run, &review)?;
    }
    if local {
        return Ok(receipt);
    }
    let saved = app
        .db
        .commit_context_refresh(w, cid, &session, Some(&selection), receipt)?;
    Ok(result_of(&saved))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_miss_never_recommends_another_devices_actions() {
        let result = with_installation(
            json!({"items":[],"visible":{"items":[{"host":"second"}]}}),
            json!({"status":"no_matching_release","visible":{"items":[{"host":"first"}]}}),
        );
        assert_eq!(result["visible"]["items"], json!([{"host":"first"}]));
        assert!(result["installation"].get("visible").is_none());
    }

    #[test]
    fn trusted_source_takes_precedence_over_generic_pairing_help() {
        let empty = json!({"items":[],"status":"no_visible_capabilities","next":"verify pairing"});
        for status in ["installable", "host_required"] {
            let result = with_installation(
                empty.clone(),
                json!({"status":status,"next":"select package"}),
            );
            assert!(result.get("next").is_none());
            assert_eq!(result["installation"]["next"], "select package");
        }
        let blocked = with_installation(empty, json!({"status":"device_management_unavailable"}));
        assert_eq!(blocked["next"], "verify pairing");
    }
}
