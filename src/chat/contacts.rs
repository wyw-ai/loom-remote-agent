//! Owner-only read projection. Follow a receipt or an existing Agent DM.
//! The acting Agent always comes from a verified conversation.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    scope_id: Option<String>,
    agent_id: Option<String>,
    peer_scope: Option<String>,
    path: Vec<String>,
    after: Option<u64>,
    limit: Option<u64>,
}

// Bound each catalog lookup by the number of distinct participants on this
// page. A batch of sends to the same peer shouldn't reload its configuration.
struct Agents<'a> {
    app: &'a App,
    bindings: BTreeMap<String, Binding>,
    checked: BTreeMap<String, bool>,
}
impl Agents<'_> {
    fn get(&mut self, subject: &str) -> Option<Binding> {
        let b = self.bindings.get(subject)?;
        let id = b.agent()?;
        let enabled = self.checked.entry(subject.to_owned()).or_insert_with(|| {
            self.app
                .catalog
                .get_agent(&b.owner, false, id)
                .is_ok_and(|a| a["enabled"] != false)
        });
        enabled.then(|| b.clone())
    }
    fn pair(&mut self, entry: &Value) -> Option<(Binding, Binding)> {
        Some((
            self.get(entry["sender"].as_str()?)?,
            self.get(entry["peer"].as_str()?)?,
        ))
    }
}

impl Gateway {
    // Opening a contact from a personal RA conversation must never
    // manufacture a Chat DM to satisfy an administrative read.
    fn direct_contact(&self, me: &Binding, id: &str, agents: &mut Agents<'_>) -> Result<Binding> {
        ensure!(me.is_owner(), "expected a personal RA conversation");
        let subject = agents
            .bindings
            .values()
            .find(|b| direct::native_pair(me, b) == Some(id))
            .context("missing Agent binding")?
            .subject
            .clone();
        agents.get(&subject).context("inactive Agent")
    }

    // Both the viewer's own DM and each candidate DM must have exactly
    // two participants. Never accept a human, remote issuer or group as
    // the other Agent. Only a nonempty conversation is a contact.
    fn counterpart(
        &self,
        room: &Value,
        member: &Binding,
        agents: &mut Agents<'_>,
    ) -> Option<Binding> {
        let members = room["members"].as_array()?;
        let actor = self.actor(member);
        if room["kind"] != "dm"
            || members.len() != 2
            || !members.iter().any(|m| m["actor"] == actor)
        {
            return None;
        }
        let other = &members.iter().find(|m| m["actor"] != actor)?["actor"];
        let peer = agents.get(other["subject"].as_str()?)?;
        (self.actor(&peer) == *other).then_some(peer)
    }

    pub(super) async fn contact_peers(
        &self,
        app: &App,
        me: &Binding,
        args: &Value,
    ) -> Result<Value> {
        let sources = args
            .get("source_message_ids")
            .map(|v| serde_json::from_value::<Vec<String>>(v.clone()))
            .transpose()?;
        ensure!(
            args.as_object()
                .is_some_and(|o| o.len() == 1 + usize::from(sources.is_some()))
                && sources
                    .as_ref()
                    .is_none_or(|ids| args["agent_id"].is_string()
                        && ids.len() <= 100
                        && ids.iter().all(|id| !id.is_empty() && id.len() <= 128)),
            "expected one source and at most 100 native message IDs"
        );
        let mut agents = self.local_agents(app, &me.owner)?;
        let current = if let Some(id) = args["agent_id"].as_str() {
            self.direct_contact(me, id, &mut agents)?
        } else {
            let root = self
                .call(
                    me,
                    "get_scope",
                    &json!({"scope_id":strval(args,"scope_id")?}),
                )
                .await?;
            self.counterpart(&root, me, &mut agents)
                .context("expected an Agent DM")?
        };
        // Chat has one DM per pair. Its summaries include both directions
        // and pre-existing conversations, even outside the loaded window.
        let mut peers = Vec::new();
        for room in self.scopes(&current).await? {
            if room["last_position"].as_u64().unwrap_or(0) == 0 {
                continue;
            }
            if let Some(other) = self.counterpart(&room, &current, &mut agents) {
                peers.push(json!({"id":room["scope_id"], "from":self.actor(&current),
                    "to":self.actor(&other), "created_at":room["last_message"]["created_at"]}));
            }
        }
        peers.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
        let mut contacts = Vec::new();
        if let Some(ids) = sources {
            for row in app
                .db
                .chat_direct_contacts(&self.site, &current, &ids, None)?
            {
                let Some((from, to)) = agents.pair(&row) else {
                    continue;
                };
                if peers
                    .iter()
                    .any(|p| p["id"] == row["scope"] && p["to"] == self.actor(&to))
                {
                    contacts.push(json!({"id":row["id"],"source_message_id":row["revision"],
                        "created_at":row["created_at"],"from":self.actor(&from),"to":self.actor(&to)}));
                }
            }
        }
        Ok(json!({"peers":peers,"contacts":contacts}))
    }

    fn local_agents<'a>(&self, app: &'a App, owner: &str) -> Result<Agents<'a>> {
        let bindings = app
            .db
            .chat_list(&self.site)?
            .into_iter()
            .filter(|b| b.owner == owner && b.bound && b.agent().is_some())
            .map(|b| (b.subject.clone(), b))
            .collect();
        Ok(Agents {
            app,
            bindings,
            checked: BTreeMap::new(),
        })
    }

    // Peek only in the displayed range. Recheck even on an empty poll: a
    // remote send can finish after the last visible message in the source.
    async fn attach_contacts(
        &self,
        app: &App,
        reader: &Binding,
        scope: &str,
        low: u64,
        page: &mut Value,
        end: u64,
        known_scope: Option<&Value>,
    ) -> Result<()> {
        let high = page["messages"]
            .as_array()
            .and_then(|v| v.last())
            .and_then(|m| m["position"].as_u64())
            .unwrap_or(end);
        ensure!(
            low > 0 && high <= i64::MAX as u64 && low <= i64::MAX as u64,
            "invalid history interval"
        );
        page["contacts"] = json!([]);
        if low > high {
            return Ok(());
        }
        let entries = app.db.chat_contacts(
            &self.site,
            &reader.owner,
            scope,
            (low.max(high.saturating_sub(199)) as i64, high as i64),
            None,
        )?;
        if entries.is_empty() {
            return Ok(());
        }
        let current;
        let room = if let Some(room) = known_scope {
            room
        } else {
            current = self
                .call(reader, "get_scope", &json!({"scope_id":scope}))
                .await?;
            &current
        };
        let mut agents = self.local_agents(app, &reader.owner)?;
        let active: Vec<_> = entries
            .iter()
            .filter_map(|e| {
                if room["audience_revision"] != e["revision"] {
                    return None;
                }
                let (from, to) = agents.pair(e)?;
                Some(json!({"id":e["id"],"source_position":e["source_position"],
                "created_at":e["created_at"],"from":self.actor(&from),"to":self.actor(&to)}))
            })
            .collect();
        page["contacts"] = active.into();
        Ok(())
    }

    pub(super) async fn history_with_contacts(
        &self,
        app: &App,
        me: &Binding,
        args: &Value,
    ) -> Result<Value> {
        let mut history = args.clone();
        let low = history
            .as_object_mut()
            .and_then(|m| m.remove("activity_from"))
            .and_then(|n| n.as_u64())
            .context("invalid activity cursor")?;
        let scope = strval(&history, "scope_id")?;
        let mut page = self.call(me, "read_history", &history).await?;
        self.attach_contacts(
            app,
            me,
            scope,
            low,
            &mut page,
            history["after"].as_u64().unwrap_or(0),
            None,
        )
        .await?;
        Ok(page)
    }

    pub(super) async fn inspect_contact(
        &self,
        app: &App,
        me: &Binding,
        args: &Value,
    ) -> Result<Value> {
        let window: Window = serde_json::from_value(args.clone())?;
        let depth = window.path.len() + usize::from(window.peer_scope.is_some());
        ensure!(
            (1..=6).contains(&depth) && window.path.iter().all(|id| id.len() <= 80),
            "invalid contact path"
        );
        let mut agents = self.local_agents(app, &me.owner)?;
        // Check the actual human's membership, then validate every hop again
        // on every page, including nested views opened from an old dialog.
        ensure!(
            window.agent_id.is_some() != window.scope_id.is_some(),
            "choose exactly one source"
        );
        let mut room = if let Some(id) = &window.scope_id {
            self.call(me, "get_scope", &json!({"scope_id":id})).await?
        } else {
            Value::Null
        };
        let mut last = None;
        if let Some(scope) = &window.peer_scope {
            let current = if let Some(id) = &window.agent_id {
                self.direct_contact(me, id, &mut agents)?
            } else {
                self.counterpart(&room, me, &mut agents)
                    .context("expected an Agent DM")?
            };
            room = self
                .call(&current, "get_scope", &json!({"scope_id":scope}))
                .await?;
            ensure!(
                room["scope_id"] == *scope && room["last_position"].as_u64().is_some_and(|n| n > 0),
                "missing conversation"
            );
            let other = self
                .counterpart(&room, &current, &mut agents)
                .context("expected a local Agent pair")?;
            last = Some((None, current, other));
        }
        for id in &window.path {
            let row = if room.is_null() {
                let agent = window.agent_id.as_deref().context("missing native Agent")?;
                let current = self.direct_contact(me, agent, &mut agents)?;
                app.db
                    .chat_direct_contacts(&self.site, &current, &[], Some(id))?
                    .pop()
                    .context("unknown native contact")?
            } else {
                let origin = strval(&room, "scope_id")?;
                let row = app
                    .db
                    .chat_contacts(&self.site, &me.owner, origin, (1, i64::MAX), Some(id))?
                    .pop()
                    .context("unknown contact")?;
                ensure!(
                    room["audience_revision"] == row["revision"],
                    "source changed"
                );
                row
            };
            let (sender, peer) = agents.pair(&row).context("inactive contact")?;
            let target = self
                .call(&sender, "get_scope", &json!({"scope_id":row["scope"]}))
                .await?;
            let members = target["members"].as_array().context("missing members")?;
            ensure!(
                target["kind"] == "dm"
                    && target["scope_id"] == row["scope"]
                    && members.len() == 2
                    && members.iter().any(|m| m["actor"] == self.actor(&sender))
                    && members.iter().any(|m| m["actor"] == self.actor(&peer))
                    && row["audience"] == audience(&target),
                "destination changed"
            );
            room = target;
            last = Some((Some(row), sender, peer));
        }
        let (edge, sender, peer) = last.context("missing route")?;
        let scope = strval(&room, "scope_id")?;
        let limit = window.limit.unwrap_or(41);
        let anchor = edge
            .as_ref()
            .map_or(&room["last_position"], |e| &e["target_position"])
            .as_u64()
            .filter(|n| *n > 0)
            .context("missing anchor")?;
        let offset = if edge.is_some() { limit / 2 + 1 } else { limit };
        let mut after = window
            .after
            .unwrap_or_else(|| anchor.saturating_sub(offset));
        ensure!(
            (1..=50).contains(&limit) && after < i64::MAX as u64,
            "invalid page"
        );
        let mut page = self
            .call(
                &sender,
                "read_history",
                &json!({"scope_id":scope,"after":after,"limit":limit}),
            )
            .await?;
        if window.after.is_none() {
            // The gateway can shrink a page for large bodies. Keep the anchor
            // in view and let the UI page backward from its actual position.
            let contains_anchor = |page: &Value| {
                page["messages"].as_array().is_some_and(|list| {
                    list.iter().any(|m| {
                        m["position"] == anchor
                            && edge.as_ref().is_none_or(|e| {
                                m["message_id"] == e["message"]
                                    && m["author"] == self.actor(&sender)
                            })
                    })
                })
            };
            if !contains_anchor(&page) {
                after = anchor - 1;
                page = self
                    .call(
                        &sender,
                        "read_history",
                        &json!({"scope_id":scope,"after":after,"limit":limit}),
                    )
                    .await?;
                ensure!(contains_anchor(&page), "missing anchor");
            }
        }
        let from = self.actor(&sender);
        let to = self.actor(&peer);
        ensure!(
            page["messages"].as_array().is_some_and(|messages| messages
                .iter()
                .all(|msg| msg["scope_id"] == scope
                    && (msg["author"] == from || msg["author"] == to))),
            "unexpected conversation"
        );
        self.attach_contacts(
            app,
            &sender,
            scope,
            if window.after.is_some() {
                after.saturating_sub(40).max(1)
            } else {
                after + 1
            },
            &mut page,
            after,
            Some(&room),
        )
        .await?;
        page["from"] = from;
        page["to"] = to;
        page["anchor_position"] = anchor.into();
        Ok(page)
    }
}
