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

pub(super) async fn execute(app: &App, w: &Work, call: &Value) -> Result<Value> {
    let run = &w.run;
    let cid = s(call, "id")?;
    if call["tool_id"] == "discover_capabilities" {
        let query = call["arguments"]["query"].as_str().unwrap_or("").trim();
        let session = app
            .db
            .get(s(run, "owner")?, "session", s(run, "session_id")?)?;
        let mut result = app
            .catalog
            .discover_capabilities(run, &session, &call["arguments"])
            .map_err(anyhow::Error::msg)?;
        if let Some(docs) =
            oi_docs::suggest(app, run, &objects(&call["directory"]), &call["arguments"])
        {
            if docs["next"].is_string() && result["status"] == "no_visible_capabilities" {
                result["next"] = docs["next"].clone();
            }
            result["documentation"] = docs;
        }
        if crate::catalog::Catalog::fixed_access(run, &session) {
            result["scope"] = json!(
                "This Session has a fixed selection. Only active actions can run here. Refresh can reload selected bindings but cannot expand the selection."
            );
            return Ok(result);
        }
        // A host label is a hint for the next discovery only. Never start a
        // device search against it or replace it with the suggested ID.
        if result["status"] == "no_visible_target" && result["reason"].is_string() {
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
    let (review, selection, receipt) = app
        .catalog
        .access_plan(run, &session, call)
        .map_err(anyhow::Error::msg)?;
    if call["access_review"].is_object() && call["access_review"] != review {
        bail!("Access request expired because the target or permission changed")
    }
    if receipt["unchanged"] == true {
        return Ok(receipt);
    }
    if review["needs_admin"] == true {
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
            bail!("The requested action has not been approved")
        }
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
