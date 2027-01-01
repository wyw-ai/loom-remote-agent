//! Navigation index only. No copies of messages or private model context.
use super::*;

// The host has already verified this trigger belongs to the same audience.
// Never accept a model-supplied source, or infer one from the last active chat.
pub(super) fn origin(
    c: &Connection,
    b: &Binding,
    run: &Value,
    peer: &str,
    destination: &str,
) -> Result<Option<Value>> {
    let (scope, pos, rev) = if run["chat_input"] == true {
        let event = load(c, &b.owner, "event", field(run, "chat_event_id")?)?;
        let (Some(scope), Some(pos), Some(rev)) = (
            event["scope_id"].as_str(),
            event["position"].as_i64(),
            event["audience_revision"].as_str(),
        ) else {
            return Ok(None);
        };
        (scope.to_owned(), pos, rev.to_owned())
    } else {
        // Native user messages are keyed by their event ID. Only an exact,
        // unambiguous trigger can anchor a receipt, including after a handoff.
        let Some([input]) = run["inputs"].as_array().map(Vec::as_slice) else {
            return Ok(None);
        };
        let Some(id) = input["id"].as_str() else {
            return Ok(None);
        };
        let Some(pos) = c.query_row(
            "SELECT seq FROM objects WHERE kind='direct_message' AND owner=? AND parent=? AND id=?
             AND json_extract(doc,'$.role')='user'",
            params![b.owner,b.agent().ok_or(StoreError::NotFound)?,id],
            |r| r.get::<_, i64>(0),
        ).optional()? else { return Ok(None) };
        (format!("ra-direct:{}", b.subject), pos, id.to_owned())
    };
    if scope == destination || pos < 1 || rev.is_empty() || b.subject == peer {
        return Ok(None);
    }
    let local: bool = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_bindings a JOIN chat_bindings b
         ON a.site=b.site AND a.owner=b.owner WHERE a.subject=? AND a.bound=1 AND b.subject=?
         AND b.bound=1 AND b.principal LIKE 'a:%')",
        params![b.subject, peer],
        |r| r.get(0),
    )?;
    Ok(local.then(|| {
        json!({"ref":id("contact"),"origin":scope,"position":pos,
         "revision":rev,"peer":peer,"at":chrono::Utc::now().to_rfc3339()})
    }))
}

// Same transaction as chat_outgoing.message, including receipt recovery.
pub(super) fn confirm(c: &Connection, b: &Binding, plan: &Value, receipt: &Value) -> Result<()> {
    let Some(v) = plan.get("contact") else {
        return Ok(());
    };
    let Some(position) = receipt["position"].as_i64().filter(|p| *p > 0) else {
        return Ok(());
    };
    c.execute(
        "INSERT INTO chat_contacts(ref,subject,peer,op,origin,source_position,
            source_revision,target_position,sent_at) VALUES(?,?,?,?,?,?,?,?,?)",
        params![
            field(v, "ref")?,
            b.subject,
            field(v, "peer")?,
            field(plan, "op")?,
            field(v, "origin")?,
            v["position"].as_i64().ok_or(StoreError::NotFound)?,
            field(v, "revision")?,
            position,
            field(v, "at")?
        ],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn chat_contacts(
        &self,
        site: &str,
        owner: &str,
        origin: &str,
        range: (i64, i64),
        reference: Option<&str>,
    ) -> Result<Vec<Value>> {
        self.contact_rows(site, owner, origin, range, reference, None)
    }

    pub(crate) fn chat_direct_contacts(
        &self,
        site: &str,
        b: &Binding,
        message_ids: &[String],
        reference: Option<&str>,
    ) -> Result<Vec<Value>> {
        if message_ids.is_empty() && reference.is_none() {
            return Ok(vec![]);
        }
        self.contact_rows(
            site,
            &b.owner,
            &format!("ra-direct:{}", b.subject),
            (1, i64::MAX),
            reference,
            Some((b, message_ids)),
        )
    }

    fn contact_rows(
        &self,
        site: &str,
        owner: &str,
        origin: &str,
        range: (i64, i64),
        reference: Option<&str>,
        direct: Option<(&Binding, &[String])>,
    ) -> Result<Vec<Value>> {
        self.read(|c| {
            let mut sql = String::from(
                "SELECT t.ref,t.source_position,t.source_revision,t.target_position,
                        t.sent_at,t.subject,t.peer,outbox.scope,outbox.doc
                 FROM chat_contacts t JOIN chat_outgoing outbox
                   ON outbox.subject=t.subject AND outbox.op=t.op
                 JOIN chat_bindings a ON a.subject=t.subject AND a.bound=1
                 JOIN chat_bindings b ON b.subject=t.peer AND b.bound=1 AND b.site=a.site AND b.owner=a.owner
                 WHERE a.site=? AND a.owner=? AND t.origin=? AND t.source_position BETWEEN ? AND ?",
            );
            let mut args = params![site, owner, origin, range.0, range.1].to_vec();
            if let Some((b, ids)) = direct {
                sql.push_str(" AND t.subject=? AND EXISTS(SELECT 1 FROM objects i
                    WHERE i.owner=a.owner AND i.kind='direct_message' AND i.seq=t.source_position
                    AND i.id=t.source_revision AND a.principal='a:' || i.parent AND json_extract(i.doc,'$.role')='user')");
                args.push(&b.subject);
                if !ids.is_empty() {
                    sql.push_str(" AND t.source_revision IN (");
                    sql.push_str(&vec!["?";ids.len()].join(","));
                    sql.push(')');
                    for id in ids { args.push(id); }
                }
            }
            if let Some(ref id) = reference {
                sql.push_str(" AND t.ref=?");
                args.push(id);
            }
            sql.push_str(" ORDER BY t.source_position,t.sent_at,t.ref");
            let stmt = c.prepare(&sql)?;
            let mut rows = stmt.query(args.as_slice())?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                let doc: Value = serde_json::from_str(&row.get::<_, String>(8)?)?;
                if doc["message"].is_string() {
                    list.push(json!({
                        "id": row.get::<_, String>(0)?,
                        "source_position": row.get::<_, i64>(1)?,
                        "revision": row.get::<_, String>(2)?,
                        "target_position": row.get::<_, i64>(3)?,
                        "created_at": row.get::<_, String>(4)?,
                        "sender": row.get::<_, String>(5)?,
                        "peer": row.get::<_, String>(6)?,
                        "scope": row.get::<_, String>(7)?,
                        "audience": doc["audience"], "message": doc["message"]
                    }));
                }
            }
            Ok(list)
        })
    }
}
