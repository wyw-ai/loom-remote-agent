//! A private coordination Matter and one-shot arrangements. Both use the
//! normal wakeup queue. A proposed next step only commits when its Run does.
use super::*;

#[cfg(test)]
#[path = "initiative_tests.rs"]
mod tests;

const CONTINUE: &str = "matter.continue";
const REVIEW: &str = "matter.review";

fn bump(c: &Connection, owner: &str, m: &mut Value) -> Result<()> {
    m["revision"] = json!(m["revision"].as_i64().unwrap_or(0) + 1);
    m["updated_at"] = json!(now(c)?);
    workflow::persist(c, owner, m)
}
fn main_for(a: &Value, rows: &[Value]) -> Option<Value> {
    if let Some(mid) = a["matter"]["main_id"].as_str() {
        rows.iter().find(|v| v["matter_id"] == mid).cloned()
    } else {
        rows.iter().find(|v| v["initiative"].is_object()).cloned()
    }
}
fn authority(a: &Value) -> &'static str {
    if a["matter"]["review_owner"] == "one" {
        "one"
    } else if a["matter"]["main_id"].is_string() || a["work_mode"] != "matter" {
        "external"
    } else {
        "ra"
    }
}
fn defaults() -> Value {
    json!({"enabled":true,"revision":0,"earliest_minutes":30,"latest_minutes":240,"idle":0})
}
fn eligible(m: &Value) -> bool {
    m["initiative_work"] == true && m["status"] == "active" && m["reception"] != true
}
fn gap(m: &Value) -> Value {
    json!({"matter_id":m["matter_id"],"title":m["title"],"revision":m["revision"]})
}
fn overview(c: &Connection, owner: &str, agent: &str) -> Result<Value> {
    overview_from(
        c,
        owner,
        agent,
        &workflow::rows(c, owner, agent)?,
        &permits::pending_sessions(c, owner, agent)?,
    )
}
pub(super) fn overview_from(
    c: &Connection,
    owner: &str,
    agent: &str,
    rows: &[Value],
    pending: &std::collections::HashSet<String>,
) -> Result<Value> {
    let a = prompt::agent_for_run(c, owner, agent, None)?.0;
    let m = main_for(&a, rows).unwrap_or_default();
    let mut view = m.get("initiative").cloned().unwrap_or_else(defaults);
    view["owner"] = authority(&a).into();
    if view["owner"] != "ra" {
        view["enabled"] = false.into();
        view["earliest_at"] = Value::Null;
        view["latest_at"] = Value::Null;
    }
    view["main_id"] = m
        .get("matter_id")
        .unwrap_or(&a["matter"]["main_id"])
        .clone();
    view["session_id"] = m["session_id"].clone();
    view["gaps"] = json!(
        rows.iter()
            .filter(|v| eligible(v)
                && v["needs_review"] == true
                && !pending.contains(v["session_id"].as_str().unwrap_or_default()))
            .map(gap)
            .collect::<Vec<_>>()
    );
    Ok(view)
}
fn ensure_main(c: &Connection, owner: &str, agent: &str) -> Result<Option<Value>> {
    let a = match prompt::agent_for_run(c, owner, agent, None) {
        Ok((a, _)) => a,
        Err(StoreError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    if authority(&a) != "ra" {
        return Ok(None);
    }
    if let Some(raw)=c.query_row("SELECT doc FROM matters WHERE owner=? AND agent=? AND json_extract(doc,'$.initiative.revision') IS NOT NULL LIMIT 1",
        [owner,agent],|r|r.get::<_,String>(0)).optional()? {
        return Ok(Some(serde_json::from_str(&raw)?))
    }
    let mut m = bind(
        c,
        owner,
        agent,
        &json!({"matter_id":id("main"),"title":"自主安排","goal":"照看已答应的事情，按实际需要安排工作和自己的时间。"}),
    )?;
    workflow::mark(c, owner, field(&m, "session_id")?)?;
    m["initiative"] = defaults();
    workflow::persist(c, owner, &m)?;
    Ok(Some(m))
}

// Internal names have a stable identity, distinct from public reminder keys.
// A consumed row cannot become due again through an old reader or a handoff.
fn timer(c: &Connection, owner: &str, m: &Value, kind: &str, due: Option<i64>) -> Result<()> {
    let agent = field(m, "agent_id")?;
    let mid = field(m, "matter_id")?;
    let name = format!("_matter/{kind}/{mid}");
    if let Some(due) = due {
        let wid = id("wake");
        let doc = json!({"wakeup_id":wid,"wakeup_key":name,"revision":1,"agent_id":agent,"session_id":m["session_id"],
            "matter_id":mid,"matter_kind":kind,"state":"scheduled","separate_run":true});
        c.execute("INSERT INTO wakeups(owner,agent,name,id,revision,due,doc) VALUES(?,?,?,?,1,?,?)
         ON CONFLICT(owner,agent,name) DO UPDATE SET id=excluded.id,revision=1,due=excluded.due,doc=excluded.doc",
          params![owner,agent,name,wid,due,doc.to_string()])?;
    } else {
        c.execute("DELETE FROM wakeups WHERE owner=? AND agent=? AND name=? AND json_extract(doc,'$.matter_kind')=?",params![owner,agent,name,kind])?;
    }
    Ok(())
}
fn window(c: &Connection, owner: &str, m: &mut Value) -> Result<()> {
    let t = now(c)?;
    let p = &mut m["initiative"];
    let due = if p["enabled"] == true {
        let early = p["earliest_minutes"].as_i64().unwrap_or(30);
        let late = p["latest_minutes"].as_i64().unwrap_or(240);
        let idle = p["idle"].as_i64().unwrap_or(0).clamp(0, 6);
        // Explicit windows retain both bounds. Quiet defaults stretch to a day.
        let spread = if p["custom"] == true {
            1
        } else {
            1 << idle.min(3)
        };
        let start = t + (early * spread).min(10080) * 60;
        let end = t + if spread == 1 {
            late
        } else {
            (late * spread).min(1440)
        } * 60;
        p["earliest_at"] = json!(start * 1000);
        p["latest_at"] = json!(end * 1000);
        Some(end)
    } else {
        p["earliest_at"] = Value::Null;
        p["latest_at"] = Value::Null;
        None
    };
    timer(c, owner, m, REVIEW, due)?;
    workflow::persist(c, owner, m)
}
fn configure(c: &Connection, owner: &str, agent: &str, req: &Value, model: bool) -> Result<Value> {
    keys(
        req,
        &[
            "enabled",
            "expected_revision",
            "earliest_minutes",
            "latest_minutes",
        ],
    )?;
    let mut m =
        ensure_main(c, owner, agent)?.ok_or_else(|| conflict("Review is managed by the host"))?;
    let p = &mut m["initiative"];
    if req["expected_revision"] != p["revision"] {
        return Err(conflict(
            "Review settings changed. Inspect initiative first.",
        ));
    }
    if model && p["enabled"] == false {
        return Err(conflict("Automatic review paused by owner"));
    }
    let read = |k: &str| {
        req[k]
            .as_i64()
            .filter(|v| (1..=10080).contains(v))
            .ok_or_else(|| invalid("Expected 1..10080 whole minutes"))
    };
    let (start, end) = (read("earliest_minutes")?, read("latest_minutes")?);
    if end < start {
        return Err(invalid("latest_minutes must be >= earliest_minutes"));
    }
    let enabled = if model {
        true
    } else {
        req["enabled"]
            .as_bool()
            .ok_or_else(|| invalid("enabled required"))?
    };
    p["revision"] = json!(p["revision"].as_i64().unwrap_or(0) + 1);
    p["enabled"] = enabled.into();
    p["custom"] = true.into();
    p["scheduled_by"] = json!(if model { "agent" } else { "owner" });
    p["gap_at"] = Value::Null;
    p["earliest_minutes"] = start.into();
    p["latest_minutes"] = end.into();
    p["idle"] = 0.into();
    window(c, owner, &mut m)?;
    if model {
        Ok(m["initiative"].clone())
    } else {
        overview(c, owner, agent)
    }
}

pub(super) fn clear(c: &Connection, owner: &str, m: &mut Value) -> Result<()> {
    if m["next"].is_string() {
        timer(c, owner, m, CONTINUE, None)?;
    }
    for k in ["next", "due_at", "needs_review", "next_tools"] {
        m.as_object_mut().unwrap().remove(k);
    }
    Ok(())
}
pub(super) fn claimed(
    c: &Connection,
    owner: &str,
    m: &mut Value,
    run: &mut Value,
    args: &Value,
) -> Result<()> {
    if run["input"].get("host_turn_scope").is_some() || run["context_branch"].is_object() {
        return Ok(());
    }
    m["initiative_work"] = true.into();
    m["status"] = "active".into();
    if args.get("completion_condition").is_some() {
        m["completion_condition"] = text(args, "completion_condition", 2048)?.into();
    }
    workflow::persist(c, owner, m)?;
    if m["session_id"] == run["session_id"] {
        attach_goal(run, m);
    }
    Ok(())
}
fn attach_goal(run: &mut Value, m: &Value) {
    if m["completion_condition"].is_string()
        && run["goal"].is_null()
        && run["input"].get("host_turn_scope").is_none()
    {
        run["goal"] =
            json!({"objective":m["goal"],"completion_condition":m["completion_condition"]});
    }
}
pub(in crate::store) fn admitted(
    c: &Connection,
    owner: &str,
    m: &mut Value,
    run: &mut Value,
) -> Result<()> {
    if !eligible(m) {
        return Ok(());
    }
    if m["next"].is_string() || m["needs_review"] == true {
        if m["next"].is_string() {
            run["previous_plan"] = m["next"].clone();
        }
        // These are display identifiers only. The normal admission, current
        // catalog and per-call grants still decide what is actually callable.
        if run["input"]["type"] == CONTINUE && m["next_tools"].is_array() {
            run["disclosed_host_tools"] = m["next_tools"].clone();
            run["recent_host_tools"] = m["next_tools"].clone();
        }
        clear(c, owner, m)?;
        bump(c, owner, m)?;
    }
    if run["input"]["type"] != CONTINUE {
        m["streak"] = 0.into();
        m["last_next"] = Value::Null;
        m["review_return"] = false.into();
        workflow::persist(c, owner, m)?;
    }
    attach_goal(run, m);
    Ok(())
}

// A conversational request belongs to this Session. Leave admission open for
// replies and real events, but do not invent an input while the user decides.
fn awaiting_reply(c: &Connection, owner: &str, m: &Value) -> Result<bool> {
    permits::awaiting_reply(c, owner, field(m, "agent_id")?, field(m, "session_id")?)
}
fn blocked(c: &Connection, owner: &str, m: &Value) -> Result<bool> {
    Ok(awaiting_reply(c, owner, m)? || pending_input(c, owner, m)?)
}
fn pending_input(c: &Connection, owner: &str, m: &Value) -> Result<bool> {
    let sid = field(m, "session_id")?;
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM operation_watches WHERE owner=? AND due IS NOT NULL AND json_extract(doc,'$.session_id')=?) OR EXISTS(SELECT 1 FROM wakeups WHERE owner=? AND due IS NOT NULL AND json_extract(doc,'$.session_id')=? AND json_extract(doc,'$.matter_kind') IS NULL) OR EXISTS(SELECT 1 FROM matter_inbox WHERE owner=? AND agent=? AND mid=? AND consumed=0)",
        params![owner,sid,owner,sid,owner,field(m,"agent_id")?,field(m,"matter_id")?],|r|r.get(0))?)
}
fn arrange(c: &Connection, owner: &str, run: &mut Value, m: &Value, args: &Value) -> Result<Value> {
    keys(
        args,
        &["next", "after_seconds", "report", "completion_condition"],
    )?;
    if !eligible(m)
        || run["transferred_to"].is_string()
        || run["goal_completed"] == true
        || blocked(c, owner, m)?
    {
        return Err(conflict(
            "Arrange only active work without a pending decision, input, timer or callback.",
        ));
    }
    let next = text(args, "next", 2048)?;
    let delay = args
        .get("after_seconds")
        .unwrap_or(&json!(0))
        .as_i64()
        .filter(|s| (0..=31536000).contains(s))
        .ok_or_else(|| invalid("after_seconds out of range"))?;
    let mut plan = json!({"next":next,"after_seconds":delay,"revision":m["revision"]});
    for k in ["report", "completion_condition"] {
        if args.get(k).is_some() {
            plan[k] = text(args, k, 2048)?.into();
        }
    }
    run["arrangement"] = plan;
    save(c, "run", run)?;
    Ok(
        json!({"arranged":true,"next":next,"after_seconds":delay,"effect":"Run ends after tools settle. Work will resume automatically."}),
    )
}
fn plan(c: &Connection, owner: &str, m: &mut Value, proposal: &Value) -> Result<()> {
    let repeated = m["last_next"] == proposal["next"];
    let streak = if repeated {
        m["streak"].as_u64().unwrap_or(0) + 1
    } else {
        0
    };
    let backoff = if streak == 0 {
        0
    } else {
        (15_i64 << streak.min(13)).min(86400)
    };
    let delay = proposal["after_seconds"].as_i64().unwrap_or(0).max(backoff);
    let due = now(c)? + delay + i64::from(delay > 0);
    m["next"] = proposal["next"].clone();
    m["last_next"] = m["next"].clone();
    m["streak"] = streak.into();
    if let Some(condition) = proposal.get("completion_condition") {
        m["completion_condition"] = condition.clone();
    }
    m["due_at"] = json!(due * 1000);
    m["needs_review"] = false.into();
    bump(c, owner, m)?;
    timer(c, owner, m, CONTINUE, Some(due))
}

pub(super) fn private_review(m: &Value, run: &Value) -> bool {
    m["initiative"].is_object()
        && run["input"]["source"] == "loom"
        && run["input"]["type"] == REVIEW
        && run["matter_id"] == m["matter_id"]
        && run["input"]["wakeup_id"].is_string()
}
pub(super) fn action(
    c: &Connection,
    owner: &str,
    run: &mut Value,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let m = current(c, owner, field(run, "session_id")?)?.ok_or(StoreError::NotFound)?;
    let agent = field(&m, "agent_id")?;
    if run["agent_id"] != agent
        || run["context_branch"].is_object()
        || run["input"].get("host_turn_scope").is_some()
    {
        return Err(StoreError::NotFound);
    }
    if name == "arrange" {
        return arrange(c, owner, run, &m, args);
    }
    let main = private_review(&m, run)
        && authority(&prompt::agent_for_run(c, owner, agent, None)?.0) == "ra"
        && !workflow::closed(&m);
    if name == "review" && (main || m["work_scope"] == workflow::scope("private", &json!(agent))) {
        return configure(c, owner, agent, args, true);
    }
    if name != "resume_matter" || !main || m["initiative"]["enabled"] != true {
        return Err(StoreError::NotFound);
    }
    keys(args, &["matter_id", "expected_revision", "instruction"])?;
    let mut target = lookup(c, owner, agent, text(args, "matter_id", 160)?)?;
    if target["revision"] != args["expected_revision"]
        || !eligible(&target)
        || target["needs_review"] != true
        || active(c, owner, field(&target, "session_id")?)?
        || blocked(c, owner, &target)?
    {
        return Err(conflict(
            "Work has moved, is blocked or already has a next step",
        ));
    }
    let next = text(args, "instruction", 2048)?;
    target["review_return"] = true.into();
    plan(c, owner, &mut target, &json!({"next":next}))?;
    Ok(json!({"matter_id":target["matter_id"],"scheduled":true,"revision":target["revision"]}))
}

fn has_watch(c: &Connection, owner: &str, m: &Value) -> Result<bool> {
    Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM matter_watches WHERE owner=? AND agent=? AND mid=? AND due IS NOT NULL)",
    [owner,field(m,"agent_id")?,field(m,"matter_id")?],|r|r.get(0))?)
}

// No text classification of an answer. A missing disposition goes to the
// private coordinator once, with no authority to send a public reply.
pub(in crate::store) fn finished(c: &Connection, run: &Value) -> Result<()> {
    if !run["matter_id"].is_string()
        || run["context_branch"].is_object()
        || run["context_wait"].is_object()
        || run["input"].get("host_turn_scope").is_some()
        || run["transferred_to"].is_string()
    {
        return Ok(());
    }
    let owner = field(run, "owner")?;
    let agent = field(run, "agent_id")?;
    let Some(mut m) = current(c, owner, field(run, "session_id")?)? else {
        return Ok(());
    };
    if m["agent_id"] != agent
        || m["matter_id"] != run["matter_id"]
        || m["initiative"].is_object()
        || m["initiative_work"] != true
    {
        return Ok(());
    }
    if run["status"] != "completed" || awaiting_reply(c, owner, &m)? {
        return Ok(());
    }
    if run["goal_completed"] == true
        && (eligible(&m) || m["status"] == "completed")
        && run["goal_evidence"].is_string()
        && !pending_input(c, owner, &m)?
    {
        clear(c, owner, &mut m)?;
        m["status"] = "completed".into();
        m["evidence"] = json!(
            run["goal_evidence"]
                .as_str()
                .unwrap()
                .chars()
                .take(2048)
                .collect::<String>()
        );
        bump(c, owner, &mut m)?;
    }
    let mut gap = false;
    if eligible(&m) && !pending_input(c, owner, &m)? {
        let proposal = &run["arrangement"];
        if proposal["next"].is_string()
            && proposal["revision"] == m["revision"]
            && run["goal_completed"] != true
        {
            let mut tools = vec![];
            for k in ["recent_host_tools", "disclosed_host_tools"] {
                for name in run[k]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|v| v.is_string())
                {
                    if tools.len() < 8 && !tools.contains(name) {
                        tools.push(name.clone());
                    }
                }
            }
            m["next_tools"] = json!(tools);
            plan(c, owner, &mut m, proposal)?;
        } else if !has_watch(c, owner, &m)?
            && m["review_return"] != true
            && m["needs_review"] != true
        {
            m["needs_review"] = true.into();
            bump(c, owner, &mut m)?;
            gap = true;
        }
    }
    let Some(mut main) = ensure_main(c, owner, agent)? else {
        return Ok(());
    };
    if main["initiative"]["enabled"] != true || workflow::closed(&main) {
        return Ok(());
    }
    // A live window must not drift away under a stream of incoming work.
    if !main["initiative"]["latest_at"].is_number() {
        window(c, owner, &mut main)?;
    }
    if gap {
        let sooner = (now(c)? + 5) * 1000;
        let t = main["initiative"]["gap_at"]
            .as_i64()
            .unwrap_or(sooner)
            .min(sooner);
        main["initiative"]["gap_at"] = json!(t);
        timer(c, owner, &main, REVIEW, Some(t / 1000))?;
        workflow::persist(c, owner, &main)?;
    } else if main["initiative"]["idle"].as_i64().unwrap_or(0) > 0 {
        main["initiative"]["idle"] = 0.into();
        let deadline = main["initiative"]["earliest_at"].as_i64().unwrap_or(0) / 1000;
        if main["initiative"]["gap_at"].is_null() {
            timer(c, owner, &main, REVIEW, Some(deadline.max(now(c)? + 1)))?;
        }
        workflow::persist(c, owner, &main)?;
    }
    Ok(())
}

// Only the personal Session sees this bounded, non-message projection.
fn brief(c: &Connection, owner: &str, agent: &str) -> Result<Value> {
    let mut items = vec![];
    let pending = permits::pending_sessions(c, owner, agent)?;
    for m in workflow::rows(c, owner, agent)? {
        if m["initiative_work"] != true
            || workflow::closed(&m)
            || pending.contains(field(&m, "session_id")?)
        {
            continue;
        }
        let mut v = gap(&m);
        v["status"] = m["status"].clone();
        v["updated_at"] = m["updated_at"].clone();
        v["due_at"] = m["due_at"].clone();
        let missing = eligible(&m)
            && m["needs_review"] == true
            && !pending_input(c, owner, &m)?
            && !active(c, owner, field(&m, "session_id")?)?;
        v["needs_review"] = missing.into();
        if missing && m["work_source"] == "ra" {
            v["goal"] = json!(
                m["goal"]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(320)
                    .collect::<String>()
            );
        }
        items.push(v);
    }
    items.sort_by_key(|v| {
        (
            v["needs_review"] != true,
            std::cmp::Reverse(v["updated_at"].as_i64()),
        )
    });
    let count = items.len();
    items.truncate(12);
    Ok(json!({"count":count,"work":items}))
}

impl Store {
    pub(crate) fn initiative(
        &self,
        owner: &str,
        agent: &str,
        settings: Option<&Value>,
    ) -> Result<Value> {
        if let Some(req) = settings {
            self.tx(|c| configure(c, owner, agent, req, false))
        } else {
            self.read(|c| overview(c, owner, agent))
        }
    }
    pub(crate) fn inspect_initiative(&self, run: &Value) -> Result<Value> {
        let owner = field(run, "owner")?;
        let agent = field(run, "agent_id")?;
        self.read(|c| {
            let m = current(c, owner, field(run, "session_id")?)?.ok_or(StoreError::NotFound)?;
            if m["agent_id"] != agent || run["context_branch"].is_object() {
                return Err(StoreError::NotFound);
            }
            let mut v = overview(c, owner, agent)?;
            for k in ["session_id", "main_id", "gaps"] {
                v.as_object_mut().unwrap().remove(k);
            }
            if private_review(&m, run) && v["owner"] == "ra" {
                v["overview"] = brief(c, owner, agent)?;
            }
            Ok(v)
        })
    }
    pub(crate) fn goal_matter_state(&self, w: &Work) -> Result<Value> {
        self.read(|c|{
            let run=work::run_for_lease(c,w)?;
            let Some(m)=current(c,field(&run,"owner")?,field(&run,"session_id")?)? else{return Ok(Value::Null)};
            if m["agent_id"]!=run["agent_id"] || m["matter_id"]!=run["matter_id"]{return Ok(Value::Null)}
            let p=&run["arrangement"];
            let owner=field(&run,"owner")?;
            let decision=eligible(&m)&&awaiting_reply(c,owner,&m)?;
            let waiting=decision || (eligible(&m)&&pending_input(c,owner,&m)?);
            let arranged=!waiting && eligible(&m) && p["revision"]==m["revision"] && p["next"].is_string();
            Ok(json!({"status":if decision{json!("waiting_user")}else if waiting{json!("waiting_event")}else{m["status"].clone()},
                "private_review":private_review(&m,&run),
                "managed":m["initiative_work"]==true && m["completion_condition"].is_string(),
                "waiting":waiting,"transferred":run["transferred_to"].is_string(),"arranged":arranged,
                "next":if arranged {&p["next"]}else{&m["next"]},"report":p["report"]}))
        })
    }

    pub(in crate::store) fn due_matter(
        &self,
        c: &Connection,
        owner: &str,
        doc: &Value,
        limit: Option<u64>,
    ) -> Result<bool> {
        let agent = field(doc, "agent_id")?;
        let mid = field(doc, "matter_id")?;
        let wid = field(doc, "wakeup_id")?;
        let kind = field(doc, "matter_kind")?;
        let review = kind == REVIEW;
        let drop_timer = || -> Result<bool> {
            c.execute("DELETE FROM wakeups WHERE id=?", [wid])?;
            Ok(false)
        };
        let mut m = match lookup(c, owner, agent, mid) {
            Ok(m) => m,
            Err(StoreError::NotFound) => return drop_timer(),
            Err(e) => return Err(e),
        };
        let sid = field(&m, "session_id")?.to_owned();
        let defer = |sec: i64| -> Result<bool> {
            c.execute(
                "UPDATE wakeups SET due=unixepoch()+? WHERE id=?",
                params![sec, wid],
            )?;
            Ok(false)
        };
        if doc["session_id"] != sid || workflow::closed(&m) {
            return drop_timer();
        }
        if review {
            let a = match prompt::agent_for_run(c, owner, agent, None) {
                Ok((a, _)) => a,
                Err(StoreError::NotFound) => return drop_timer(),
                Err(e) => return Err(e),
            };
            if authority(&a) != "ra" || m["initiative"]["enabled"] != true {
                // If the Agent later returns to Matter mode a new commitment
                // will schedule a fresh window rather than reuse a stale date.
                if m["initiative"].is_object() {
                    for k in ["earliest_at", "latest_at", "gap_at"] {
                        m["initiative"][k] = Value::Null;
                    }
                    workflow::persist(c, owner, &m)?;
                }
                return drop_timer();
            }
        } else if !eligible(&m) || !m["next"].is_string() {
            return drop_timer();
        } else if awaiting_reply(c, owner, &m)? {
            // A decision supersedes even an already scheduled continuation.
            // Its real reply can make a fresh plan. Do not poll the timer.
            clear(c, owner, &mut m)?;
            bump(c, owner, &mut m)?;
            return Ok(false);
        }
        if active(c, owner, &sid)? {
            return defer(5);
        }
        if pending_input(c, owner, &m)? {
            return defer(15);
        }
        let t = now(c)?;
        let content = if review {
            let mut summary = brief(c, owner, agent)?;
            let p = &mut m["initiative"];
            let new_gap = p["gap_at"].is_number()
                && summary["work"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["needs_review"] == true);
            p["gap_at"] = Value::Null;
            if !new_gap && p["earliest_at"].as_i64().unwrap_or(0) > t * 1000 {
                let due = p["latest_at"].as_i64().unwrap_or(t * 1000) / 1000;
                timer(c, owner, &m, REVIEW, Some(due))?;
                workflow::persist(c, owner, &m)?;
                return Ok(false);
            }
            p["last_review_at"] = json!(t * 1000);
            p["idle"] = json!(if new_gap {
                0
            } else {
                p["idle"].as_i64().unwrap_or(0) + 1
            });
            window(c, owner, &mut m)?;
            // Keep changing facts with this input. The wakeup receipt retains
            // the identity used to route a single-input transfer.
            let p = &m["initiative"];
            summary["window"] = json!({"revision":p["revision"],"scheduled_by":p["scheduled_by"],"earliest_minutes":p["earliest_minutes"],
                "latest_minutes":p["latest_minutes"],"now_ms":p["last_review_at"],"next_by_ms":p["latest_at"]});
            format!("[Private review] {summary}")
        } else {
            format!(
                "[Own next step] {}\nCheck existing progress before continuing. No new user input or permissions.",
                field(&m, "next")?
            )
        };
        // Commit the receipt, consumption and wakeup together. No broadcast.
        let event = create(
            c,
            owner,
            "event",
            &id("evt"),
            None,
            json!({"source":"loom","type":kind,"agent_id":agent,"matter_id":mid,"wakeup_id":wid,"content":content}),
        )?;
        inbox::enqueue(c, owner, &m, &json!({"event_id":event["id"]}))?;
        if !self.admit_inbox(c, owner, &m, limit)? {
            return Err(conflict("Matter admission unavailable"));
        }
        Ok(true)
    }
}
