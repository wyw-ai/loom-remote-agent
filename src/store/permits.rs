//! One decision per owner, Agent and behavior or concrete tool. A pending
//! request belongs to a conversation and is never a fourth state.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
mod behavior;
mod channel;
mod delegated;
mod migration;
use behavior::BEHAVIOR;
use channel::*;
pub(super) use migration::migrate_native_questions;
const KIND: &str = "tool_permission";

#[derive(Default)]
pub(crate) struct ReplyContext {
    pub external: bool,
    pub has_input: bool,
    pub waiting_for_reply: bool,
    pub pending: Vec<Value>,
}
fn conflict(s: &str) -> StoreError {
    StoreError::Conflict(s.into())
}
fn digest(x: &Value) -> String {
    format!("{:x}", Sha256::digest(x.to_string().as_bytes()))
}
pub(crate) fn tool_id(owner: &str, agent: &str, key: &str, member: &str) -> String {
    format!("tool_{}", digest(&json!([owner, agent, key, member])))
}
fn rows(c: &Connection, owner: &str, agent: &str) -> Result<Vec<Value>> {
    fetch_many(
        c,
        "SELECT doc FROM objects WHERE kind='tool_permission' AND owner=? AND parent=? ORDER BY seq DESC",
        params![owner, agent],
    )
}
pub(crate) fn overrides(
    c: &Connection,
    owner: &str,
    agent: &str,
) -> Result<BTreeMap<(String, String), String>> {
    rows(c, owner, agent)?
        .iter()
        .filter(|r| r["ref"] != BEHAVIOR)
        .map(|r| {
            Ok((
                (field(r, "ref")?.into(), field(r, "member")?.into()),
                field(r, "status")?.into(),
            ))
        })
        .collect()
}
fn current(
    c: &Connection,
    owner: &str,
    agent: &str,
    key: &str,
    member: &str,
) -> Result<Option<Value>> {
    match load(c, owner, KIND, &tool_id(owner, agent, key, member)) {
        Ok(v) if v["agent_id"] == agent && v["ref"] == key && v["member"] == member => Ok(Some(v)),
        Err(StoreError::NotFound) => Ok(None),
        Ok(_) => Err(StoreError::NotFound),
        Err(e) => Err(e),
    }
}
pub(crate) fn tool_state(
    c: &Connection,
    owner: &str,
    agent: &str,
    key: &str,
    member: &str,
    default: &str,
) -> Result<String> {
    match current(c, owner, agent, key, member)? {
        Some(v) => Ok(field(&v, "status")?.into()),
        None => Ok(default.into()),
    }
}
fn visible(r: &Value) -> Value {
    let mut out = if r["ref"] == BEHAVIOR {
        json!({"kind":"behavior","description":r["actions"][0]})
    } else {
        json!({"kind":"tool"})
    };
    for k in [
        "id",
        "agent_id",
        "ref",
        "name",
        "host_name",
        "actions",
        "status",
        "pending",
        "reason",
        "request_id",
        "decision",
        "origin",
        "updated_at",
        "revision",
    ] {
        if !r[k].is_null() {
            out[k] = r[k].clone()
        }
    }
    out
}
fn persist(c: &Connection, owner: &str, agent: &str, mut r: Value) -> Result<Value> {
    let key = field(&r, "ref")?;
    let member = r["actions"][0]
        .as_str()
        .ok_or(StoreError::NotFound)?
        .to_owned();
    let rid = tool_id(owner, agent, key, &member);
    r["agent_id"] = agent.into();
    r["member"] = member.into();
    r["updated_at"] = now(c)?.into();
    r["revision"] = id("rev").into();
    if r["id"] == rid && r["owner"] == owner {
        save(c, KIND, &r)?;
    } else {
        r = create(c, owner, KIND, &rid, Some(agent), r)?;
    }
    Ok(visible(&r))
}
fn request_tool(
    c: &Connection,
    owner: &str,
    agent: &str,
    review: &Value,
    source: &Value,
) -> Result<Value> {
    let key = field(review, "ref")?;
    let member = review["members"][0].as_str().ok_or(StoreError::NotFound)?;
    if review["members"].as_array().is_none_or(|a| a.len() != 1) {
        return Err(conflict("request one tool at a time"));
    }
    let mut row = current(c, owner, agent, key, member)?
        .unwrap_or_else(|| json!({"ref":key,"actions":[member],"status":"ask"}));
    if row["status"] != "ask" {
        return Ok(visible(&row));
    }
    // Only a reply from the original conversation can settle a
    // request. Never send its reason or receipt to another conversation.
    let same_thread = |other: &Value| {
        ["session_id", "source", "conversation"]
            .iter()
            .all(|k| other["proposal"][*k] == source[*k])
    };
    if row["pending"] == true {
        let mut result = visible(&row);
        if !same_thread(&row) {
            for k in ["reason", "request_id"] {
                result.as_object_mut().unwrap().remove(k);
            }
        }
        return Ok(result);
    }
    // A plain-text answer should never have two possible targets.
    if source["conversation"].is_string()
        && rows(c, owner, agent)?
            .iter()
            .any(|r| r["pending"] == true && same_thread(r))
    {
        return Err(conflict(
            "finish the pending tool request in this conversation first",
        ));
    }
    if source["event"].is_string() && source["event"] == row["last_decision_event"] {
        return Err(conflict(
            "respect the user's decision; do not request again on this message",
        ));
    }
    row["pending"] = true.into();
    row["request_id"] = id("request").into();
    row["reason"] = review["reason"].clone();
    row["name"] = review["name"].clone();
    row["host_name"] = review["host_name"].clone();
    row["origin"] = source["source"].clone();
    row["proposal"] = source.clone();
    row["decision"] = Value::Null;
    persist(c, owner, agent, row)
}
fn change(
    c: &Connection,
    owner: &str,
    agent: &str,
    mut row: Value,
    op: &str,
    source: &str,
) -> Result<Value> {
    if op == "deny" && row["pending"] != true {
        return Err(conflict("no pending request"));
    }
    let status = match op {
        "allow" => "allow",
        "ask" | "deny" => "ask",
        "ban" => "ban",
        _ => return Err(conflict("unknown permission operation")),
    };
    row["decision"] = op.into();
    row["origin"] = source.into();
    row["status"] = status.into();
    row["pending"] = false.into();
    for k in ["request_id", "proposal", "reason"] {
        row.as_object_mut().unwrap().remove(k);
    }
    persist(c, owner, agent, row)
}
// Reception can direct an answer back to its owning Matter. Only that
// Matter gets the actual proposal, and only on the original conversation.
pub(super) fn pending_sessions(
    c: &Connection,
    owner: &str,
    agent: &str,
) -> Result<std::collections::HashSet<String>> {
    let stmt = c.prepare(
        "SELECT DISTINCT json_extract(doc,'$.proposal.session_id') FROM objects
         WHERE kind='tool_permission' AND owner=? AND parent=?
           AND CAST(json_extract(doc,'$.pending') AS TEXT) IN ('1','true')
           AND json_extract(doc,'$.proposal.event') IS NOT NULL
           AND json_extract(doc,'$.proposal.session_id') IS NOT NULL",
    )?;
    Ok(stmt
        .query_map([owner, agent], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?)
}

pub(super) fn awaiting_reply(c: &Connection, owner: &str, agent: &str, sid: &str) -> Result<bool> {
    Ok(pending_sessions(c, owner, agent)?.contains(sid))
}

// Only unanswered questions follow the same Matter to its next Session.
// Keep the adapter's conversation and the original evidence unchanged.
pub(super) fn handoff(
    c: &Connection,
    owner: &str,
    agent: &str,
    old: &str,
    next: &str,
) -> Result<()> {
    for mut row in rows(c, owner, agent)? {
        if row["pending"] != true {
            continue;
        }
        let proposal = &mut row["proposal"];
        if proposal["session_id"] != old || !proposal["event"].is_string() {
            continue;
        }
        let event = load(c, owner, "event", field(proposal, "event")?)?;
        if event["_behavior_input"] == true && proposal["conversation"] == old {
            proposal["conversation"] = next.into();
        }
        proposal["session_id"] = next.into();
        save(c, KIND, &row)?;
    }
    Ok(())
}

fn same_context(row: &Value, run: &Value, o: &Value) -> bool {
    let p = &row["proposal"];
    row["pending"] == true
        && p["session_id"] == run["session_id"]
        && p["source"] == o["source"]
        && p["conversation"] == o["conversation"]
}

impl Store {
    pub(crate) fn access_rows(&self, owner: &str, agent: &str) -> Result<Value> {
        self.scoped_access_rows(owner, agent, false)
    }
    pub(crate) fn scoped_access_rows(
        &self,
        owner: &str,
        agent: &str,
        local_only: bool,
    ) -> Result<Value> {
        let cat = self.catalog.as_ref().ok_or(StoreError::NotFound)?;
        let mut items = cat
            .scoped_permissions(owner, agent, local_only)
            .map_err(StoreError::Invalid)?;
        let stored = self.read(|c| rows(c, owner, agent))?;
        let index: BTreeMap<_, _> = stored
            .iter()
            .map(|r| (r["id"].as_str().unwrap_or_default(), r))
            .collect();
        for item in &mut items {
            item["kind"] = "tool".into();
            if let Some(row) = index.get(item["id"].as_str().unwrap_or_default()) {
                for k in [
                    "status",
                    "pending",
                    "reason",
                    "request_id",
                    "decision",
                    "origin",
                    "updated_at",
                    "revision",
                ] {
                    if !row[k].is_null() {
                        item[k] = row[k].clone()
                    }
                }
            }
        }
        items.extend(stored.iter().filter(|r| r["ref"] == BEHAVIOR).map(visible));
        items.sort_by_key(|v| v["pending"] != true);
        Ok(json!({"items":items}))
    }
    pub(crate) fn decide_access(
        &self,
        owner: &str,
        agent: &str,
        rid: &str,
        op: &str,
        body: &Value,
        key: &str,
    ) -> Result<Value> {
        let inventory = self.access_rows(owner, agent)?;
        let tool = inventory["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == rid)
            .ok_or(StoreError::NotFound)?;
        self.tx(|c| {
            let spec = json!([agent, rid, op, body]);
            if let Some(v) = replay(c, owner, "tool.decision", Some(key), &spec)? {
                return Ok(serde_json::from_str(&v)?);
            }
            let row = current(
                c,
                owner,
                agent,
                field(tool, "ref")?,
                tool["actions"][0].as_str().unwrap(),
            )?
            .or_else(|| (tool["ref"] != BEHAVIOR).then(|| tool.clone()))
            .ok_or(StoreError::NotFound)?;
            behavior::check_version(&row, body)?;
            let v = change(c, owner, agent, row, op, "administrator")?;
            remember(c, owner, "tool.decision", Some(key), &spec, &v.to_string())?;
            Ok(v)
        })
    }
    pub(crate) fn reply_context(&self, run: &Value) -> Result<ReplyContext> {
        self.read(|c| {
            let Some(o) = origin(c, run)? else {
                return Ok(ReplyContext {
                    waiting_for_reply: awaiting_reply(
                        c,
                        field(run, "owner")?,
                        field(run, "agent_id")?,
                        field(run, "session_id")?,
                    )?,
                    ..Default::default()
                });
            };
            let external = o["native"] != true;
            let pending = rows(c, field(run, "owner")?, field(run, "agent_id")?)?
                .iter()
                .filter(|r| same_context(r, run, &o))
                .map(visible)
                .collect();
            Ok(ReplyContext {
                external,
                has_input: true,
                waiting_for_reply: false,
                pending,
            })
        })
    }
    pub(crate) fn request_tool(&self, run: &Value, review: &Value) -> Result<Value> {
        self.tx(|c|{
            let o=origin(c,run)?.unwrap_or_default();
            let p=json!({"event":o["event"],"source":o["source"],"conversation":o["conversation"],"session_id":run["session_id"]});
            request_tool(c,field(run,"owner")?,field(run,"agent_id")?,review,&p)
        })
    }
    pub(crate) fn approve_inline(&self, run: &Value, review: &Value) -> Result<()> {
        self.tx(|c| {
            let owner = field(run, "owner")?;
            let agent = field(run, "agent_id")?;
            let key = field(review, "ref")?;
            let member = review["members"][0].as_str().ok_or(StoreError::NotFound)?;
            let row = current(c, owner, agent, key, member)?
                .unwrap_or_else(|| json!({"ref":key,"actions":[member]}));
            if row["status"] == "ban" {
                return Err(conflict("tool banned"));
            }
            change(c, owner, agent, row, "allow", "administrator")?;
            Ok(())
        })
    }
    pub(crate) fn channel_decision(&self, run: &Value, args: &Value, cid: &str) -> Result<Value> {
        let owner = field(run, "owner")?;
        let agent = field(run, "agent_id")?;
        let op = field(args, "operation")?;
        let rid = args["request_id"].as_str();
        let inventory = if rid.is_none() {
            self.scoped_access_rows(owner, agent, crate::catalog::Catalog::local_access(args))?
        } else {
            Value::Null
        };
        self.tx(|c| {
            let spec = json!([agent, run["id"], args]);
            if let Some(v) = replay(c, owner, "channel.decision", Some(cid), &spec)? {
                return Ok(serde_json::from_str(&v)?);
            }
            let o = origin(c, run)?.ok_or_else(|| conflict("no trusted original message"))?;
            // Check the actual pending tool before consuming the reply, including
            // requests made before the external selection became fixed.
            let session = load(c, owner, "session", field(run, "session_id")?)?;
            let fixed = crate::catalog::Catalog::fixed_access(run, &session);
            let mut row = if let Some(rid) = rid {
                let entries = rows(c, owner, agent)?;
                let mut matching = entries
                    .iter()
                    .filter(|v| same_context(v, run, &o) && v["request_id"] == rid);
                let v = matching
                    .next()
                    .ok_or_else(|| conflict("no matching request from this conversation"))?;
                if !matches!(op, "allow" | "deny" | "ban") {
                    return Err(conflict("expected allow, deny or ban"));
                }
                if entries.iter().filter(|v| same_context(v, run, &o)).count() != 1 {
                    return Err(conflict(
                        "ambiguous reply; review the pending tools in settings",
                    ));
                }
                if v["ref"] != BEHAVIOR && fixed && !crate::catalog::Catalog::local_access(v) {
                    return Err(conflict("fixed external selection"));
                }
                claim_evidence(c, owner, &o, Some(&v["proposal"]), cid)?;
                v.clone()
            } else {
                if !matches!(op, "ban" | "unban") {
                    return Err(conflict(
                        "allow and deny require the original pending request",
                    ));
                }
                let tool = inventory["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| {
                        r["ref"] != BEHAVIOR
                            && r["ref"] == args["ref"]
                            && r["actions"] == args["actions"]
                    })
                    .ok_or(StoreError::NotFound)?;
                if fixed && !crate::catalog::Catalog::local_access(tool) {
                    return Err(conflict("fixed external selection"));
                }
                claim_evidence(c, owner, &o, None, cid)?;
                current(
                    c,
                    owner,
                    agent,
                    field(tool, "ref")?,
                    tool["actions"][0].as_str().unwrap(),
                )?
                .unwrap_or_else(|| tool.clone())
            };
            if op == "unban" && row["status"] != "ban" {
                return Err(conflict("only a banned tool can be unbanned"));
            }
            let op = if op == "unban" { "ask" } else { op };
            row["last_decision_event"] = o["event"].clone();
            let v = change(c, owner, agent, row, op, field(&o, "source")?)?;
            remember(
                c,
                owner,
                "channel.decision",
                Some(cid),
                &spec,
                &v.to_string(),
            )?;
            Ok(v)
        })
    }
}
#[cfg(test)]
mod tests_for_access;
