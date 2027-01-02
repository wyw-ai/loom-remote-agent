//! Only the API needs login credentials. A separate worker checks decisions
//! against the current local bindings in the same transaction as the rule edit.
use super::*;

impl Store {
    pub(crate) fn sync_login_authority(&self, cfg: &crate::config::Config) -> Result<()> {
        let Some(login) = &cfg.loom_login else {
            return self.tx(|c| {
                c.execute(
                    "DELETE FROM instance_settings WHERE name='login_admins'",
                    [],
                )?;
                Ok(())
            });
        };
        let admins: Vec<Value> = cfg
            .tokens
            .values()
            .filter(|who| who.admin)
            .filter_map(|who| login.actor(who).map(|actor| json!([who.owner, actor])))
            .collect();
        self.tx(|c| {
            c.execute(
                "INSERT INTO instance_settings(name,value) VALUES('login_admins',?)
                ON CONFLICT(name) DO UPDATE SET value=excluded.value",
                [serde_json::to_string(&admins)?],
            )?;
            Ok(())
        })
    }

    pub(crate) fn input_author(&self, owner: &str, eid: &str) -> Result<(Value, bool)> {
        self.read(|c| {
            let event = load(c, owner, "event", eid)?;
            let allowed = can_manage(c, owner, &event)?;
            Ok((event["_loom_sender"].clone(), allowed))
        })
    }
}

// Native credentials decide RA rules. Other authenticated adapters keep
// their existing channel contract and never acquire a platform admin role.
pub(super) fn can_manage(c: &Connection, owner: &str, event: &Value) -> Result<bool> {
    if event["source"].as_str().is_some_and(|s| s != "user") {
        return Ok(true);
    }
    let sender = &event["_loom_sender"];
    let admins: Option<String> = c
        .query_row(
            "SELECT value FROM instance_settings WHERE name='login_admins'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if sender["mapped"] == true {
        let Some(admins) = admins else {
            return Ok(false);
        };
        return Ok(sender["admin"] == true
            && serde_json::from_str::<Vec<Value>>(&admins)?
                .contains(&json!([owner, sender["actor"]])));
    }
    // A pre-login message without a verified author may not approve on a
    // newly linked site. Preserve the standalone owner contract otherwise.
    Ok(sender["admin"] == true || admins.is_none() && sender["delegated"] != true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn approval_is_local_and_rechecked_at_write_time() -> Result<()> {
        let db = Store::open(":memory:")?;
        db.tx(|c| {
            let actor = json!({"issuer":"auth","subject":"user"});
            let mut event = json!({"source":"user","_behavior_input":true});
            assert!(can_manage(c, "o", &event)?);
            c.execute(
                "INSERT INTO instance_settings(name,value) VALUES('login_admins',?)",
                [json!([["o", actor]]).to_string()],
            )?;
            assert!(!can_manage(c, "o", &event)?);
            event["_loom_sender"] = json!({"mapped":true,"admin":false,"actor":actor});
            assert!(!can_manage(c, "o", &event)?);
            event["_loom_sender"]["admin"] = true.into();
            assert!(can_manage(c, "o", &event)?);
            assert!(!can_manage(c, "other", &event)?);
            event["_loom_sender"]["actor"]["issuer"] = "other".into();
            assert!(!can_manage(c, "o", &event)?);
            c.execute(
                "DELETE FROM instance_settings WHERE name='login_admins'",
                [],
            )?;
            event["_loom_sender"]["actor"] = actor;
            assert!(!can_manage(c, "o", &event)?);
            Ok(())
        })
    }
}
