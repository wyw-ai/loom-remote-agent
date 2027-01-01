//! Resolve an owner/Agent address before asking Chat to open a DM.
//! Chat and native work have distinct histories. No implicit forwarding.
use super::*;

#[derive(Debug)]
pub(crate) struct NativeDirect;
impl std::fmt::Display for NativeDirect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Use the RA direct conversation with this Agent")
    }
}
impl std::error::Error for NativeDirect {}

impl Binding {
    pub(super) fn is_owner(&self) -> bool {
        self.bound && self.principal.strip_prefix("u:") == Some(self.owner.as_str())
    }
}

// Bindings supplied together here are resolved by the same Gateway site.
pub(super) fn native_pair<'a>(left: &'a Binding, right: &'a Binding) -> Option<&'a str> {
    if !left.bound || !right.bound || left.owner != right.owner {
        return None;
    }
    if left.is_owner() {
        right.agent()
    } else if right.is_owner() {
        left.agent()
    } else {
        None
    }
}

fn dm_peer<'a>(me: &Value, room: &'a Value) -> Option<&'a Value> {
    if room["kind"] != "dm" {
        return None;
    }
    let [a, b] = room["members"].as_array()?.as_slice() else {
        return None;
    };
    match (&a["actor"] == me, &b["actor"] == me) {
        (true, false) => Some(&b["actor"]),
        (false, true) => Some(&a["actor"]),
        _ => None,
    }
}

pub(super) fn annotate_history(me: &Value, agents: &[Value], rooms: &mut [Value]) {
    for room in rooms {
        let Some(peer) = dm_peer(me, room) else {
            continue;
        };
        if let Some(agent) = agents
            .iter()
            .find(|a| a["native_direct"] == true && a["actor"] == *peer)
        {
            room["native_agent_id"] = agent["agent_id"].clone();
        }
    }
}

impl Gateway {
    // Both open_dm and send_message(to=...) can create a DM. Never
    // rewrite an Agent's choice of tool or silently change recipients.
    pub(super) fn check_peer(&self, app: &App, b: &Binding, peer: &Value) -> Result<()> {
        if peer["issuer"] != self.issuer {
            return Ok(());
        }
        let Some(other) = app
            .db
            .chat_list(&self.site)?
            .into_iter()
            .find(|p| peer["subject"] == p.subject && p.owner == b.owner)
        else {
            return Ok(());
        };
        ensure!(other.bound, "Chat binding no longer active");
        if native_pair(b, &other).is_some() {
            if b.agent().is_some() {
                bail!(
                    "This peer is your RA owner. Use send_direct_message with to=owner for the personal inbox."
                )
            }
            return Err(NativeDirect.into());
        }
        Ok(())
    }
    pub(super) fn check_room(&self, app: &App, b: &Binding, room: &Value) -> Result<()> {
        if room["kind"] == "dm" {
            let peer = dm_peer(&self.actor(b), room).context("invalid Chat DM participants")?;
            self.check_peer(app, b, peer)?;
        }
        Ok(())
    }
    pub(super) async fn check_user_address(
        &self,
        app: &App,
        b: &Binding,
        action: &str,
        args: &Value,
    ) -> Result<()> {
        if !b.is_owner() {
            return Ok(());
        }
        if action == "open_dm" {
            return self.check_peer(app, b, &args["peer"]);
        }
        if let Some(peer) = args.get("to") {
            self.check_peer(app, b, peer)?
        }
        let scope = if let Some(id) = args["scope_id"].as_str() {
            id.to_owned()
        } else if let Some(msg) = args["reply_to"].as_str() {
            let original = self
                .call(b, "get_message", &json!({"message_id":msg}))
                .await?;
            strval(&original, "scope_id")?.to_owned()
        } else {
            return Ok(());
        };
        let room = self
            .call(b, "get_scope", &json!({"scope_id":scope}))
            .await?;
        self.check_room(app, b, &room)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_pairs_are_scoped_to_full_bindings() {
        let make = |p: &str| Binding {
            owner: "u".into(),
            principal: p.into(),
            subject: format!("actor-{p}"),
            bound: true,
            policy: json!({}),
        };
        let me = make("u:u");
        let agent = make("a:friday");
        assert_eq!(native_pair(&me, &agent), Some("friday"));
        assert_eq!(native_pair(&agent, &me), Some("friday"));
        for other in [
            make("a:other"),
            make("u:other"),
            Binding {
                owner: "x".into(),
                ..make("u:x")
            },
            Binding {
                bound: false,
                ..make("u:u")
            },
        ] {
            assert_eq!(native_pair(&other, &agent), None)
        }
        let me = json!({"issuer":"local","subject":"human"});
        let actor = json!({"issuer":"local","subject":"agent"});
        let roster = [json!({"actor":actor,"agent_id":"friday","native_direct":true})];
        let mut rooms = [
            json!({"kind":"dm","members":[{"actor":actor},{"actor":me}]}),
            json!({"kind":"dm","members":[{"actor":{"issuer":"remote","subject":"agent"}},{"actor":me}]}),
            json!({"kind":"group","members":[{"actor":actor},{"actor":me}]}),
            json!({"kind":"dm","members":[{"actor":actor},{"actor":{"issuer":"remote","subject":"human"}}]}),
        ];
        annotate_history(&me, &roster, &mut rooms);
        assert_eq!(rooms[0]["native_agent_id"], "friday");
        assert!(
            rooms[1..]
                .iter()
                .all(|r| r.get("native_agent_id").is_none())
        );
    }
}
