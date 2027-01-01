//! Scope by the admission record, not the visible messages or current session.
//! Moving a Matter does not change its ID. A reception can contain unrelated
//! earlier conversation, and a delegated answer has two independently billed Runs.
use super::*;

#[cfg(test)]
mod tests;

#[derive(Default)]
struct Group {
    all: Totals,
    automatic: Totals,
}

impl Group {
    fn summary(&self) -> Value {
        let mut result = self.all.summary();
        result["automatic"] = self.automatic.summary();
        result
    }
}

fn assigned<'a>(run: &'a Value, catalog: &HashMap<String, Value>) -> Option<&'a str> {
    if let Some(mid) = run["transferred_to"].as_str() {
        return catalog.contains_key(mid).then_some(mid);
    }
    let mid = run["matter_id"].as_str()?;
    let matter = catalog.get(mid)?;
    if matter["claimed_event"].is_string() && run["matter_revision"] == 1 {
        return None;
    }
    Some(mid)
}

fn interval(from: i64, to: i64) -> Result<(i64, i64)> {
    if from < 0 || from >= to {
        return Err(StoreError::Invalid("expected 0 <= from_ms < to_ms".into()));
    }
    // Creation times live on an integer-second clock. Both bounds round
    // upward to preserve [from, to) when the query includes milliseconds.
    let ceil = |ms: i64| ms / 1000 + i64::from(ms % 1000 != 0);
    Ok((ceil(from), ceil(to)))
}

fn watch_activity(c: &Connection, owner: &str, agent: &str, mid: &str) -> Result<Value> {
    // Decision counters include stopped and fulfilled watches. Never return
    // the rule program, retained sample or external event payload.
    let stmt = c.prepare(
        "SELECT CAST(json_extract(doc,'$.ignored') AS BIGINT),
                CAST(json_extract(doc,'$.collected') AS BIGINT),
                CAST(json_extract(doc,'$.woken') AS BIGINT)
         FROM matter_watches WHERE owner=? AND agent=? AND mid=?",
    )?;
    let mut rows = stmt.query([owner, agent, mid])?;
    let (mut ignored, mut collected, mut woken) = (0u64, 0u64, 0u64);
    while let Some(row) = rows.next()? {
        ignored += row.get::<_, u64>(0)?;
        collected += row.get::<_, u64>(1)?;
        woken += row.get::<_, u64>(2)?;
    }
    Ok(json!({"ignored":ignored,"collected":collected,"woken":woken}))
}

fn agent_usage_in(
    c: &Connection,
    owner: &str,
    agent: &str,
    matter_id: Option<&str>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
) -> Result<Value> {
    let scope = format!(
        "{} WHERE kind='run' AND owner=? AND json_extract(doc,'$.agent_id')=?",
        run_projection(c)
    );
    let (mut runs, period) = match (matter_id, from_ms, to_ms) {
        (Some(mid), None, None) => {
            // Other entry points can pin a Matter on the model-selection
            // snapshot even when they never opened an Inbox receipt.
            let rows = fetch_many(c, &format!(
                "{scope} AND id IN (
                  SELECT id FROM objects WHERE kind='run' AND owner=? AND json_extract(doc,'$.agent_id')=?
                    AND coalesce(json_extract(doc,'$.transferred_to'),json_extract(doc,'$.matter_id'),
                                 json_extract(doc,'$.agent_snapshot._matter.matter_id'))=?
                  UNION ALL SELECT rid FROM context_forks WHERE owner=? AND agent=? AND mid=?
                 ) ORDER BY seq"),
                 params![owner,agent,owner,agent,mid,owner,agent,mid])?;
            (rows, None)
        }
        (None, Some(start), Some(end)) => {
            let (from, to) = interval(start, end)?;
            // Filter on call creation, not Run admission. A late compression,
            // or an answer to a long-lived Run, can arrive the following day.
            let rows = fetch_many(
                c,
                &format!(
                    "{scope} AND id IN (SELECT parent FROM objects WHERE owner=?
                  AND kind IN ('model_call','compaction_call')
                  AND CAST(json_extract(doc,'$.created_at') AS BIGINT)>=?
                  AND CAST(json_extract(doc,'$.created_at') AS BIGINT)<?) ORDER BY seq"
                ),
                params![owner, agent, owner, from, to],
            )?;
            (rows, Some((from, to)))
        }
        _ => {
            return Err(StoreError::Invalid(
                "supply matter_id or both from_ms and to_ms".into(),
            ));
        }
    };

    let mids: std::collections::BTreeSet<&str> = runs
        .iter()
        .filter_map(|run| {
            run["transferred_to"]
                .as_str()
                .or_else(|| run["matter_id"].as_str())
        })
        .chain(matter_id)
        .collect();
    let mut catalog = HashMap::new();
    let stmt = c.prepare("SELECT doc FROM matters WHERE owner=? AND agent=? AND mid IN (SELECT value FROM json_each(?))")?;
    let mut rows = stmt.query(params![owner, agent, json!(mids).to_string()])?;
    while let Some(row) = rows.next()? {
        let matter: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
        if matter["reception"] != true {
            catalog.insert(field(&matter, "matter_id")?.to_owned(), matter);
        }
    }
    if let Some(mid) = matter_id {
        if !catalog.contains_key(mid) {
            return Err(StoreError::NotFound);
        }
        runs.retain(|r| assigned(r, &catalog) == Some(mid));
    }
    let mut groups: HashMap<Option<String>, Group> = HashMap::new();
    let mut automatic = Totals::default();
    let mut continuation = Totals::default();
    let mut review = Totals::default();
    let mut data = collect(c, owner, runs, false, false, period, |run, t| {
        if t.attempts == 0 {
            return;
        }
        let auto = trigger(run).0 == "automatic";
        if auto {
            automatic.merge(t);
            match trigger(run).1 {
                Some("continuation") => continuation.merge(t),
                Some("review") => review.merge(t),
                _ => {}
            }
        }
        if period.is_some() {
            let key = assigned(run, &catalog).map(str::to_owned);
            let group = groups.entry(key).or_default();
            group.all.merge(t);
            if auto {
                group.automatic.merge(t);
            }
        }
    })?;
    let mut suggestions = Totals::default();
    if let Some((from, to)) = period {
        // The input box can sample outside any Run. It belongs to the Agent
        // through its Session, never to a guessed Matter.
        let query = c.prepare("SELECT doc FROM objects WHERE owner=? AND kind='suggestion_usage'
            AND CAST(json_extract(doc,'$.created_at') AS BIGINT)>=?
            AND CAST(json_extract(doc,'$.created_at') AS BIGINT)<?
            AND parent IN (SELECT id FROM objects WHERE owner=? AND kind='session' AND json_extract(doc,'$.agent_id')=?)")?;
        let mut samples = query.query(params![owner, from, to, owner, agent])?;
        while let Some(row) = samples.next()? {
            let sample = serde_json::from_str(&row.get::<_, String>(0)?)?;
            suggestions.observe(&sample, 1);
        }
        if suggestions.attempts > 0 {
            data.totals.merge(&suggestions);
            groups.entry(None).or_default().all.merge(&suggestions);
        }
    }
    let mut result = Group {
        all: data.totals,
        automatic,
    }
    .summary();
    result["agent_id"] = json!(agent);
    result["continuation"] = continuation.summary();
    result["review"] = review.summary();
    result["suggestions"] = suggestions.summary();
    if let Some(mid) = matter_id {
        result["matter_id"] = json!(mid);
        result["title"] = catalog[mid]["title"].clone();
        result["watch_activity"] = watch_activity(c, owner, agent, mid)?;
        result["runs"] = Value::Array(data.runs);
    } else {
        result["from_ms"] = json!(from_ms);
        result["to_ms"] = json!(to_ms);
        let mut matters = groups
            .into_iter()
            .map(|(key, g)| {
                let mut item = g.summary();
                item["matter_id"] = json!(key);
                item["title"] = key
                    .as_ref()
                    .map_or(Value::Null, |k| catalog[k]["title"].clone());
                if key.is_none() {
                    item["suggestions"] = suggestions.summary();
                }
                item
            })
            .collect::<Vec<_>>();
        matters.sort_by(|a, b| {
            b["tokens"]["total"]
                .as_u64()
                .cmp(&a["tokens"]["total"].as_u64())
                .then(a["matter_id"].as_str().cmp(&b["matter_id"].as_str()))
        });
        result["matters"] = Value::Array(matters);
    }
    Ok(result)
}

impl Store {
    pub(crate) fn agent_usage(
        &self,
        owner: &str,
        agent: &str,
        matter_id: Option<&str>,
        from_ms: Option<i64>,
        to_ms: Option<i64>,
    ) -> Result<Value> {
        self.read(|c| {
            let tx = c.unchecked_transaction()?;
            agent_usage_in(&tx, owner, agent, matter_id, from_ms, to_ms)
        })
    }

    pub(crate) fn feed_usage(&self, owner: &str, agent: &str, ids: &[&str]) -> Result<Value> {
        if ids.is_empty() || ids.len() > 150 || ids.iter().any(|s| s.is_empty()) {
            return Err(StoreError::Invalid(
                "supply 1 to 150 comma-separated run_ids".into(),
            ));
        }
        self.read(|c| {
            let tx = c.unchecked_transaction()?;
            let runs = fetch_many(
                &tx,
                &format!(
                    "{} WHERE kind='run' AND owner=? AND json_extract(doc,'$.agent_id')=?
                AND id IN (SELECT value FROM json_each(?)) ORDER BY seq",
                    run_projection(&tx)
                ),
                params![owner, agent, json!(ids).to_string()],
            )?;
            let report = collect(&tx, owner, runs, false, false, None, |_, _| {})?;
            Ok(json!({"runs":report.runs}))
        })
    }
}
