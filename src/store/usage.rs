use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

mod agent;

#[derive(Default)]
struct Totals {
    attempts: u64,
    reported: u64,
    input: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
    hit: Option<u64>,
    miss: Option<u64>,
    cache_samples: u64,
    speed_samples: u64,
    timed_output: u64,
    model_micros: u64,
    decode_samples: u64,
    decode_output: u64,
    decode_micros: u64,
}

fn add(sum: &mut Option<u64>, value: Option<u64>) {
    if let Some(n) = value {
        *sum = Some(sum.unwrap_or(0).saturating_add(n));
    }
}

impl Totals {
    fn observe(&mut self, call: &Value, attempts: u64) {
        let mut receipts = u64::from(call["usage"].is_object());
        if let Some(rejected) = call["rejected_usage"].as_array() {
            for usage in rejected {
                self.observe_receipt(usage, &Value::Null);
                receipts += 1;
            }
        }
        self.attempts += attempts.max(1).max(receipts);
        self.observe_receipt(&call["usage"], &call["timing"]);
    }

    fn observe_receipt(&mut self, usage: &Value, timing: &Value) {
        let input = usage["prompt_tokens"].as_u64();
        let output = usage["completion_tokens"].as_u64();
        let total = usage["total_tokens"]
            .as_u64()
            .or_else(|| input?.checked_add(output?));
        add(&mut self.input, input);
        add(&mut self.output, output);
        add(&mut self.total, total);
        self.reported += u64::from(total.is_some());

        let hit = usage["prompt_cache_hit_tokens"]
            .as_u64()
            .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_u64());
        let miss = usage["prompt_cache_miss_tokens"].as_u64();
        let hit = hit.or_else(|| input?.checked_sub(miss?));
        let miss = miss.or_else(|| input?.checked_sub(hit?));
        // Keep the displayed counts and the denominator on the same sample.
        // A partial or contradictory receipt is not a zero-hit observation.
        if let (Some(hits), Some(misses)) = (hit, miss)
            && let Some(sum) = hits.checked_add(misses)
            && input.is_none_or(|n| n == sum)
        {
            add(&mut self.hit, hit);
            add(&mut self.miss, miss);
            self.cache_samples += 1;
        }

        if let (Some(tokens), Some(first), Some(end)) = (
            output,
            timing["first_output_us"].as_i64(),
            timing["generation_ended_us"].as_i64(),
        ) && let Some(duration) = end.checked_sub(first)
            && duration > 0
        {
            self.decode_samples += 1;
            self.decode_output = self.decode_output.saturating_add(tokens);
            self.decode_micros = self.decode_micros.saturating_add(duration as u64);
        }

        if let (Some(tokens), Some(start), Some(end)) = (
            output,
            timing["request_started_us"].as_i64(),
            timing["response_completed_us"].as_i64(),
        ) && let Some(duration) = end.checked_sub(start)
            && duration > 0
        {
            self.speed_samples += 1;
            self.timed_output = self.timed_output.saturating_add(tokens);
            self.model_micros = self.model_micros.saturating_add(duration as u64);
        }
    }

    fn tokens(&self) -> Value {
        if self.attempts == 0 {
            return json!({"input":0,"output":0,"total":0});
        }
        json!({"input":self.input,"output":self.output,"total":self.total})
    }

    fn calls(&self) -> Value {
        json!({"total":self.attempts,"reported":self.reported})
    }

    fn speed(&self) -> Value {
        let rate = (self.model_micros > 0)
            .then(|| self.timed_output as f64 * 1_000_000.0 / self.model_micros as f64);
        let decode = (self.decode_micros > 0)
            .then(|| self.decode_output as f64 * 1_000_000.0 / self.decode_micros as f64);
        json!({"output_tokens_per_second":rate,"sampled_calls":self.speed_samples,
            "decode_tokens_per_second":decode,"decode_sampled_calls":self.decode_samples})
    }

    fn cache(&self) -> Value {
        let rate = self.hit.zip(self.miss).and_then(|(hit, miss)| {
            let denominator = hit as f64 + miss as f64;
            (denominator > 0.).then(|| hit as f64 / denominator)
        });
        json!({"hit_tokens":self.hit,"miss_tokens":self.miss,"hit_rate":rate,"sampled_calls":self.cache_samples})
    }

    fn summary(&self) -> Value {
        json!({"tokens":self.tokens(),"calls":self.calls(),"cache":self.cache(),"speed":self.speed()})
    }

    fn merge(&mut self, other: &Self) {
        add(&mut self.input, other.input);
        add(&mut self.output, other.output);
        add(&mut self.total, other.total);
        add(&mut self.hit, other.hit);
        add(&mut self.miss, other.miss);
        self.attempts += other.attempts;
        self.reported += other.reported;
        self.cache_samples += other.cache_samples;
        self.speed_samples += other.speed_samples;
        self.timed_output = self.timed_output.saturating_add(other.timed_output);
        self.model_micros = self.model_micros.saturating_add(other.model_micros);
        self.decode_samples += other.decode_samples;
        self.decode_output = self.decode_output.saturating_add(other.decode_output);
        self.decode_micros = self.decode_micros.saturating_add(other.decode_micros);
    }
}

fn run_elapsed(
    c: &Connection,
    owner: &str,
    run: &Value,
    as_of_us: i64,
) -> Result<(Option<i64>, u64)> {
    let admitted = run["admitted_us"].as_i64();
    let start = admitted.or_else(|| run["created_at"].as_i64()?.checked_mul(1_000_000));
    let mut precision = if admitted.is_some() { 1 } else { 1000 };
    let end = if !super::delivery::terminal(&run["status"]) {
        Some(as_of_us)
    } else if let Some(end) = run["finished_us"].as_i64() {
        Some(end)
    } else {
        // Regular local completions commit their final step and terminal Run in one transaction.
        // A user cancellation or external delivery can occur well after the last step.
        let step_ms: Option<i64> = if run["status"] != "cancelled" && run["reply_id"].is_null() {
            c.query_row(
                "SELECT max(committed_ms) FROM run_steps WHERE run_id=?1",
                [field(run, "id")?],
                |r| r.get(0),
            )?
        } else {
            None
        };
        if let Some(ms) = step_ms {
            ms.checked_mul(1000)
        } else {
            let sec: Option<i64> = c.query_row(
                "SELECT max(json_extract(doc,'$.created_at')) FROM objects WHERE owner=?1 AND kind='event'
                 AND json_extract(doc,'$.source')='loom' AND json_extract(doc,'$.type') IN ('run.completed','run.failed','run.cancelled')
                 AND json_extract(doc,'$.run_id')=?2 AND json_extract(doc,'$.type')=?3",
                params![owner,field(run,"id")?,format!("run.{}",field(run,"status")?)],|r|r.get(0))?;
            precision = 1000;
            sec.and_then(|s| s.checked_mul(1_000_000))
        }
    };
    let elapsed = start.zip(end).map(|(s, e)| {
        if precision == 1000 {
            (e / 1_000_000).saturating_sub(s / 1_000_000).max(0) * 1000
        } else {
            e.saturating_sub(s).max(0) / 1000
        }
    });
    Ok((elapsed, precision))
}

struct Report {
    runs: Vec<Value>,
    totals: Totals,
    context_run: Option<Value>,
    context_call: Option<Value>,
    compactions: u64,
}

fn report(c: &Connection, owner: &str, id: &str, session_scope: bool) -> Result<Report> {
    let scope = if session_scope { "parent" } else { "id" };
    let runs = fetch_many(
        c,
        &format!(
            "{} WHERE kind='run' AND owner=?1 AND {scope}=?2 ORDER BY seq",
            run_projection(c)
        ),
        params![owner, id],
    )?;
    collect(c, owner, runs, session_scope, true, None, |_, _| {})
}

fn run_projection(c: &Connection) -> &'static str {
    // PostgreSQL stores doc as text. Project each row once instead of parsing the
    // entire snapshot or conversation for every field. Keep JSON numbers and
    // booleans intact: metering uses their types to distinguish unknown values.
    if c.is_postgres() {
        "SELECT json_build_object('id',id,'agent_id',r.agent_id,'status',r.status,
                'matter_id',coalesce(r.matter_id,r.agent_snapshot->'_matter'->>'matter_id',
                    (SELECT mid FROM context_forks f WHERE f.rid=objects.id AND f.owner=objects.owner AND f.agent=r.agent_id)),
                'matter_revision',r.matter_revision,'transferred_to',r.transferred_to,
                'source',r.input->>'source','input_type',r.input->>'type',
                'agent_snapshot',json_build_object('context_bytes',r.agent_snapshot->'context_bytes'),
                'admitted_us',r.admitted_us,'created_at',r.created_at,'finished_us',r.finished_us,
                'reply_id',r.reply_id)::text
         FROM objects CROSS JOIN LATERAL jsonb_to_record(doc::jsonb) AS r(
              agent_id text,status text,matter_id text,matter_revision bigint,transferred_to text,input jsonb,
              agent_snapshot jsonb,admitted_us jsonb,
              created_at jsonb,finished_us jsonb,reply_id text)"
    } else {
        "SELECT json_object('id',id,'agent_id',doc->>'agent_id','status',doc->>'status',
                'matter_id',coalesce(doc->>'matter_id',doc->>'$.agent_snapshot._matter.matter_id',
                    (SELECT mid FROM context_forks f WHERE f.rid=objects.id AND f.owner=objects.owner AND f.agent=objects.doc->>'agent_id')),
                'matter_revision',doc->>'matter_revision','transferred_to',doc->>'transferred_to',
                'source',doc->>'$.input.source','input_type',doc->>'$.input.type',
                'agent_snapshot',json_object('context_bytes',doc->>'$.agent_snapshot.context_bytes'),
                'admitted_us',doc->>'admitted_us','created_at',doc->>'created_at','finished_us',doc->>'finished_us',
                'reply_id',doc->>'reply_id') FROM objects"
    }
}

// Describe only recognized categories. External source and type strings
// may contain identifiers from a private conversation.
fn trigger(run: &Value) -> (&'static str, Option<&'static str>) {
    match (run["source"].as_str(), run["input_type"].as_str()) {
        (Some("oi.event"), Some("oi.event.received")) => ("automatic", Some("oi_event")),
        (Some("loom"), Some("wakeup.due")) => ("automatic", Some("timer")),
        (Some("loom"), Some("matter.continue")) => ("automatic", Some("continuation")),
        (Some("loom"), Some("matter.review")) => ("automatic", Some("review")),
        (Some("loom"), Some(operation::COMPLETION)) => ("automatic", Some("operation")),
        (Some("loom"), Some("matter.transfer")) => ("other", Some("transfer")),
        (Some("chat"), Some("chat.message_received")) => ("other", Some("chat")),
        (Some("user"), _) => ("user", None),
        _ => ("other", None),
    }
}

#[derive(Default)]
struct RunTotals {
    totals: Totals,
    model_calls: Vec<Value>,
}

fn collect(
    c: &Connection,
    owner: &str,
    runs: Vec<Value>,
    session_scope: bool,
    details: bool,
    period: Option<(i64, i64)>,
    mut record: impl FnMut(&Value, &Totals),
) -> Result<Report> {
    let mut report = Report {
        runs: Vec::with_capacity(runs.len()),
        totals: Totals::default(),
        context_run: runs.last().cloned(),
        context_call: None,
        compactions: 0,
    };
    let as_of = chrono::Utc::now().timestamp_micros();
    // Never copy stored message lists or tool payloads into a statistics response.
    let call_projection = if c.is_postgres() {
        "SELECT seq, (to_jsonb(m) - 'provider_attempts' || jsonb_build_object('id',id,'run_id',parent))::text,
          greatest(coalesce(m.provider_attempts,0),
              (SELECT count(*) FROM run_stream WHERE model_call_id=objects.id AND event='attempt_started'))
         FROM objects CROSS JOIN LATERAL jsonb_to_record(doc::jsonb) AS m(
              model text,reason text,status text,usage jsonb,rejected_usage jsonb,timing jsonb,
              ctx_snapshot jsonb,compressed_ranges jsonb,compaction_revision text,
              preflight_only jsonb,mode text,provider_attempts bigint)"
    } else {
        "SELECT seq,json_object('id',id,'run_id',parent,'model',doc->>'model','reason',doc->>'reason',
          'status',doc->>'status','usage',doc->'usage','rejected_usage',doc->'rejected_usage','timing',doc->'timing','ctx_snapshot',doc->'ctx_snapshot',
          'compressed_ranges',doc->'compressed_ranges','compaction_revision',doc->>'compaction_revision',
          'preflight_only',doc->'preflight_only','mode',doc->>'mode'),
          max(coalesce(doc->>'provider_attempts',0),
              (SELECT count(*) FROM run_stream WHERE model_call_id=objects.id AND event='attempt_started'))
          FROM objects"
    };
    // Batch all visible Run IDs, including historical sessions. The number of
    // database round trips must not scale with the size of the work feed.
    let when = if period.is_some() {
        " AND CAST(json_extract(doc,'$.created_at') AS BIGINT)>=? AND CAST(json_extract(doc,'$.created_at') AS BIGINT)<?"
    } else {
        ""
    };
    let calls = c.prepare_cached(&format!(
        "{call_projection} WHERE owner=? AND kind IN ('model_call','compaction_call') AND parent IN (SELECT value FROM json_each(?)){when} ORDER BY seq"
    ))?;
    let mut latest_seq = 0;
    for chunk in runs.chunks(150) {
        let ids = json!(chunk.iter().map(|run| &run["id"]).collect::<Vec<_>>()).to_string();
        let mut acc: HashMap<String, RunTotals> = HashMap::new();
        let mut rows = if let Some((from, to)) = period {
            calls.query(params![owner, ids, from, to])?
        } else {
            calls.query(params![owner, ids])?
        };
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let call: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
            let attempts = row.get(2)?;
            let run_id = field(&call, "run_id")?;
            let entry = acc.entry(run_id.to_owned()).or_default();
            let mut item = Totals::default();
            if call["preflight_only"] != true {
                item.observe(&call, attempts);
            }
            let has_legacy_summary = call["preflight_only"] != true
                && call["ctx_snapshot"].is_null()
                && call["compressed_ranges"]
                    .as_array()
                    .is_some_and(|r| !r.is_empty());
            if has_legacy_summary {
                // The old worker actually issued a separate summary request, but did not
                // persist its provider receipt. Its cost is unknown, never counted as zero.
                item.attempts += 1;
            }
            entry.totals.merge(&item);
            if details && item.attempts > 0 {
                let timing = &call["timing"];
                let elapsed = timing["response_completed_us"]
                    .as_i64()
                    .zip(timing["request_started_us"].as_i64())
                    .and_then(|(end, start)| end.checked_sub(start))
                    .filter(|n| *n >= 0)
                    .map(|n| n / 1000);
                entry.model_calls.push(json!({"model":call["model"].as_str(),"reason":call["reason"].as_str(),
                    "status":call["status"].as_str(),"mode":call["mode"].as_str(),"elapsed_ms":elapsed,
                    "tokens":item.tokens(),"calls":item.calls(),"cache":item.cache()}));
            }
            if (call["reason"] == "compaction" && call["status"] == "completed")
                || has_legacy_summary
            {
                report.compactions += 1;
            }
            // Charge background requests, but the gauge describes the input
            // actually used by the foreground decision.
            if session_scope && seq > latest_seq && call["mode"] != "background" {
                latest_seq = seq;
                report.context_run = chunk.iter().find(|r| r["id"] == run_id).cloned();
                report.context_call = Some(call);
            }
        }
        for run in chunk {
            let run_id = field(run, "id")?;
            let entry = acc.remove(run_id).unwrap_or_default();
            record(run, &entry.totals);
            report.totals.merge(&entry.totals);
            if period.is_some() {
                continue;
            }
            let (elapsed, precision) = run_elapsed(c, owner, run, as_of)?;
            let mut row = entry.totals.summary();
            row["run_id"] = json!(run_id);
            row["status"] = run["status"].clone();
            let (source, kind) = trigger(run);
            row["trigger"] = json!(source);
            row["trigger_kind"] = json!(kind);
            row["created_at"] = run["created_at"].clone();
            row["elapsed_ms"] = json!(elapsed);
            row["elapsed_precision_ms"] = json!(precision);
            if details {
                row["model_calls"] = Value::Array(entry.model_calls);
            }
            report.runs.push(row);
        }
    }
    if let Some(call) = &mut report.context_call
        && call["ctx_snapshot"].is_null()
        && call["reason"] != "compaction"
    {
        // Only legacy recent calls lack a byte snapshot. Reuse the compactor's size rules
        // on this one saved request, with no material from other calls or other tenants.
        let messages: Option<String> = c.query_row(
            "SELECT doc->'messages' FROM objects WHERE owner=?1 AND kind='model_call' AND id=?2",
            params![owner, field(call, "id")?],
            |r| r.get(0),
        )?;
        if let Some(raw) = messages {
            call["messages"] = serde_json::from_str(&raw)?;
        }
    }
    Ok(report)
}

impl Store {
    // The usage row doubles as a claim for a single automatic sample. Issue the
    // claim and charge the per-minute limit in the same write transaction.
    pub fn start_suggestion_usage(
        &self,
        owner: &str,
        session_id: &str,
        subject: &str,
        limit: u64,
        automatic_reply: Option<&str>,
    ) -> Result<Option<String>> {
        if limit == 0 {
            return Ok(None);
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let key = match automatic_reply {
            Some(reply) => {
                let scope = serde_json::to_vec(&(owner, subject, session_id, reply))?;
                format!("sample_auto_{:x}", Sha256::digest(scope))
            }
            None => id("sample"),
        };
        self.tx(|c| {
            load(c, owner, "session", session_id)?;
            if automatic_reply.is_some() && c.query_row(
                "SELECT EXISTS(SELECT 1 FROM objects WHERE kind='suggestion_usage' AND id=?)",
                [&key], |row| row.get::<_, bool>(0),
            )? {
                return Ok(None);
            }
            let written = c.execute(
                "INSERT INTO suggestion_usage(owner,subject,minute,samples) VALUES(?,?,unixepoch()/60,1)
                 ON CONFLICT(owner,subject) DO UPDATE SET minute=excluded.minute,
                 samples=CASE WHEN minute=excluded.minute THEN samples+1 ELSE 1 END
                 WHERE minute<>excluded.minute OR samples<?", params![owner,subject,limit])?;
            if written == 0 {
                return Ok(None);
            }
            create(
                c,
                owner,
                "suggestion_usage",
                &key,
                Some(session_id),
                json!({"status":"pending"}),
            )?;
            Ok(Some(key))
        })
    }

    pub fn finish_suggestion_usage(
        &self,
        owner: &str,
        id: &str,
        usage: Value,
        timing: Value,
    ) -> Result<()> {
        // A read-only suggestion can sample private material. Only numeric metering fields
        // are retained, even if a compatible provider adds unrelated response metadata.
        let counts = json!({
            "prompt_tokens":usage["prompt_tokens"].as_u64(),
            "completion_tokens":usage["completion_tokens"].as_u64(),
            "total_tokens":usage["total_tokens"].as_u64(),
            "prompt_cache_hit_tokens":usage["prompt_cache_hit_tokens"].as_u64(),
            "prompt_cache_miss_tokens":usage["prompt_cache_miss_tokens"].as_u64(),
            "prompt_tokens_details":{"cached_tokens":usage["prompt_tokens_details"]["cached_tokens"].as_u64()}
        });
        let times = json!({
            "request_started_us":timing["request_started_us"].as_i64(),
            "response_completed_us":timing["response_completed_us"].as_i64(),
            "first_output_us":timing["first_output_us"].as_i64(),"generation_ended_us":timing["generation_ended_us"].as_i64()
        });
        self.tx(|c| {
            let mut sample = load(c, owner, "suggestion_usage", id)?;
            if sample["status"] == "settled" {
                if sample["usage"] == counts && sample["timing"] == times {
                    return Ok(());
                }
                return Err(StoreError::Conflict(
                    "suggestion usage already settled".to_owned(),
                ));
            }
            sample["status"] = json!("settled");
            sample["usage"] = counts;
            sample["timing"] = times;
            save(c, "suggestion_usage", &sample)
        })
    }

    pub fn run_usage(&self, owner: &str, id: &str) -> Result<Value> {
        self.read(|c| {
            let tx = c.unchecked_transaction()?;
            let mut rows = report(&tx, owner, id, false)?.runs;
            rows.pop().ok_or(StoreError::NotFound)
        })
    }

    pub fn session_usage(&self, owner: &str, session: &Value, agent: &Value) -> Result<Value> {
        if session["owner"].as_str() != Some(owner) {
            return Err(StoreError::NotFound);
        }
        self.read(|c| {
            let tx = c.unchecked_transaction()?;
            let id = field(session, "id")?;
            let data = report(&tx, owner, id, true)?;
            let mut totals = data.totals;
            let mut suggestions = Totals::default();
            let query = tx.prepare_cached(
                "SELECT doc FROM objects WHERE kind='suggestion_usage' AND owner=?1 AND parent=?2",
            )?;
            let mut samples = query.query(params![owner, id])?;
            while let Some(row) = samples.next()? {
                let sample = serde_json::from_str(&row.get::<_, String>(0)?)?;
                totals.observe(&sample, 1);
                suggestions.observe(&sample, 1);
            }
            let context = crate::context::session_context(
                agent,
                data.context_run.as_ref(),
                data.context_call.as_ref(),
                data.compactions,
            );
            Ok(json!({
                "session_id": id,
                "tokens": totals.tokens(),
                "calls": totals.calls(),
                "cache": totals.cache(),
                "speed": totals.speed(),
                "runs": data.runs,
                "context": context,
                "suggestions": {"calls": suggestions.calls(), "tokens": suggestions.tokens()}
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_measured_requests_once_and_preserves_unknowns_across_retries_and_branches() {
        let store = Store::open(":memory:").unwrap();
        let session = store.create_session("u", json!({"id":"s"})).unwrap();
        store.tx(|db| {
            create(db,"u","run","r",Some("s"),json!({"status":"completed","admitted_us":1_000_000,"finished_us":5_560_000}))?;
            create(db,"u","model_call","m",Some("r"),json!({"status":"completed","ctx_snapshot":{"used_bytes":50,"limit_bytes":100},
                "usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120,"prompt_cache_hit_tokens":90,"prompt_cache_miss_tokens":10},
                "timing":{"request_started_us":1_000_000,"first_output_us":1_200_000,"generation_ended_us":1_450_000,"response_completed_us":1_500_000}}))?;
            for attempt in ["lost", "accepted"] {
                db.execute("INSERT INTO run_stream(run_id,model_call_id,attempt_id,event) VALUES('r','m',?1,'attempt_started')",[attempt])?;
            }
            create(db,"u","compaction_call","summary",Some("r"),json!({"reason":"compaction","status":"completed",
                "usage":{"prompt_tokens":20,"completion_tokens":10,"prompt_tokens_details":{"cached_tokens":5}},
                "timing":{"request_started_us":2_000_000,"response_completed_us":3_000_000},
                "ctx_snapshot":{"used_bytes":40,"before_bytes":150,"limit_bytes":100}}))?;
            Ok(())
        }).unwrap();
        let usage = store.session_usage("u", &session, &Value::Null).unwrap();
        assert_eq!(
            usage["tokens"],
            json!({"input":120,"output":30,"total":150})
        );
        assert_eq!(usage["calls"], json!({"reported":2,"total":3}));
        assert_eq!(
            usage["speed"],
            json!({"sampled_calls":2,"output_tokens_per_second":20.0,"decode_sampled_calls":1,"decode_tokens_per_second":80.0})
        );
        assert_eq!(
            usage["cache"],
            json!({"hit_tokens":95,"miss_tokens":25,"hit_rate":95.0/120.0,"sampled_calls":2})
        );
        assert_eq!(usage["context"]["compactions"], 1);
        assert_eq!(usage["context"]["used_bytes"], 40);
        let run = store.run_usage("u", "r").unwrap();
        assert_eq!(run, usage["runs"][0]);
        assert_eq!(run["elapsed_ms"], 4560);
        assert!(matches!(
            store.run_usage("other", "r"),
            Err(StoreError::NotFound)
        ));
        let branch = store
            .create_session("u", json!({"id":"b","parent_session_id":"s"}))
            .unwrap();
        let empty = store.session_usage("u", &branch, &Value::Null).unwrap();
        assert_eq!(empty["tokens"]["total"], 0);
        assert!(empty["cache"]["hit_rate"].is_null());
        assert!(empty["speed"]["output_tokens_per_second"].is_null());

        // Recommendations are session-only. Settling a sample twice must not duplicate
        // billing or preserve provider-specific free-text metadata about private materials.
        let sample = store
            .start_suggestion_usage("u", "s", "u", 30, None)
            .unwrap()
            .unwrap();
        assert!(matches!(
            store.start_suggestion_usage("other", "s", "other", 30, None),
            Err(StoreError::NotFound)
        ));
        let raw = json!({"prompt_tokens":9,"completion_tokens":3,"secret_text":"private"});
        let timing = json!({"request_started_us":3_000_000,"response_completed_us":4_000_000,"debug":"private"});
        for _ in 0..2 {
            store
                .finish_suggestion_usage("u", &sample, raw.clone(), timing.clone())
                .unwrap();
        }
        let with_sample = store.session_usage("u", &session, &Value::Null).unwrap();
        assert_eq!(with_sample["tokens"]["total"], 162);
        assert_eq!(with_sample["suggestions"]["tokens"]["total"], 12);
        assert_eq!(with_sample["runs"], usage["runs"]);
        assert_eq!(with_sample["context"], usage["context"]);
        assert_eq!(store.history("u", "s").unwrap(), json!([]));
        let saved = store
            .read(|c| load(c, "u", "suggestion_usage", &sample))
            .unwrap();
        assert!(!saved.to_string().contains("private"));
    }

    #[test]
    fn legacy_summary_and_provider_without_receipt_are_marked_as_partial() {
        let store = Store::open(":memory:").unwrap();
        let session = store.create_session("u", json!({"id":"s"})).unwrap();
        store
            .tx(|db| {
                create(
                    db,
                    "u",
                    "run",
                    "r",
                    Some("s"),
                    json!({"status":"completed","admitted_us":1_000_000}),
                )?;
                db.execute(
                    "INSERT INTO run_steps(run_id,step,committed_ms) VALUES('r',1,2100)",
                    [],
                )?;
                create(
                    db,
                    "u",
                    "model_call",
                    "a",
                    Some("r"),
                    json!({"status":"failed","usage":{"total_tokens":10},
                "messages":[{"role":"user","content":"legacy"}],"compressed_ranges":[[0,1]]}),
                )?;
                create(
                    db,
                    "u",
                    "model_call",
                    "b",
                    Some("r"),
                    json!({"status":"failed"}),
                )?;
                Ok(())
            })
            .unwrap();
        let usage = store.session_usage("u", &session, &Value::Null).unwrap();
        assert_eq!(usage["calls"], json!({"reported":1,"total":3}));
        assert_eq!(
            usage["tokens"],
            json!({"input":null,"output":null,"total":10})
        );
        assert_eq!(usage["context"]["compactions"], 1);
        assert!(usage["speed"]["output_tokens_per_second"].is_null());
        assert_eq!(usage["runs"][0]["elapsed_ms"], 1100);
    }
}
