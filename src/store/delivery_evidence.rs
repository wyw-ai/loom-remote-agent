//! Evidence for a local handoff. An agent's prose, Lua return value, unrelated
//! tool results and uncorrelated OI payloads are not delivery confirmations.
use super::*;

impl Store {
    /// Called after local track authorization. Even a full-mode caller gets
    /// only receipts for its own dispatch, and only for outputs the recipient
    /// explicitly returned. No tool inputs, arbitrary metadata or Note reads.
    pub(crate) fn attach_delivery_evidence(
        &self,
        owner: &str,
        actor: &str,
        result: &mut Value,
    ) -> Result<()> {
        let Some(rid) = result["run_id"].as_str() else {
            return Ok(());
        };
        let Some(reply) = result["output"]
            .as_str()
            .or_else(|| result["result"].as_str())
        else {
            return Ok(());
        };
        let receipts = self.read(|c| {
            let run = load(c, owner, "run", rid)?;
            if run["status"] != "completed" || run["transferred_to"].is_string() {
                return Ok(vec![]);
            }
            // A transfer only projects the instruction. Authenticate the
            // dispatcher against the initiating Run and follow its recorded
            // reply delivery before looking at the actual respondent's calls.
            let original;
            let source = if let Some(from) = run["transferred_from_run_id"].as_str() {
                original = load(c, owner, "run", from)?;
                if run["input"]["type"] != "matter.transfer"
                    || run["input"]["source"] != "loom"
                    || !run["matter_id"].is_string()
                    || original["transferred_to"] != run["matter_id"]
                    || original["agent_id"] != run["agent_id"]
                {
                    return Ok(vec![]);
                }
                &original
            } else {
                &run
            };
            let input = &source["input"];
            if input["source"] != "remote-agent"
                || input["type"] != "agent.dispatch"
                || input["caller_agent_id"] != actor
                || input["agent_id"] != run["agent_id"]
                || source["delivery_id"].is_null()
                || (result["operation_id"].is_string()
                    && result["operation_id"] != source["delivery_id"])
            {
                return Ok(vec![]);
            }
            let dispatch = load(c, owner, "delivery", field(source, "delivery_id")?)?;
            if dispatch["run_id"] != source["id"] || dispatch["event_id"] != input["id"] {
                return Ok(vec![]);
            }
            let delivery = matter::workflow::reply_delivery(c, owner, dispatch)?;
            if delivery["id"] != run["delivery_id"]
                || delivery["run_id"] != rid
                || delivery["event_id"] != run["input"]["id"]
            {
                return Ok(vec![]);
            }

            // The directory snapshot in each call can be large. Bound the
            // lookback and select only receipt data from this one run.
            let stmt = c.prepare(
                "SELECT doc->>'binding',doc->>'result',doc->>'oi_call_id'
                 FROM objects WHERE owner=? AND kind='tool_call' AND parent=?
                 AND doc->>'status'='completed' AND doc->>'oi_call_id' IS NOT NULL
                 AND doc->>'binding' IS NOT NULL AND doc->>'result' IS NOT NULL
                 ORDER BY seq DESC LIMIT 48",
            )?;
            let rows = stmt.query_map(params![owner, rid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut receipts = vec![];
            for row in rows {
                let (binding, body, correlation) = row?;
                if body.len() > 65536 || correlation.is_empty() {
                    continue;
                }
                if let (Ok(b), Ok(v)) = (
                    serde_json::from_str::<Value>(&binding),
                    serde_json::from_str::<Value>(&body),
                ) {
                    append(&mut receipts, reply, &b["source"], &v, &correlation);
                }
                if receipts.len() >= 8 {
                    break;
                }
            }
            Ok(receipts)
        })?;
        if !receipts.is_empty() {
            let has_files = receipts.iter().any(|r| r["kind"] == "file");
            let mut evidence = json!({"receipts":receipts});
            if has_files {
                evidence["storage"] = json!(
                    "The producing app verified these files in its own exchange. Report its relative paths and checksums as delivered. Do not search other workspaces or shells for them. Access elsewhere requires an explicit transfer."
                );
            }
            result["delivery_evidence"] = evidence;
        }
        Ok(())
    }
}

fn label(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
    })
}

fn append(
    receipts: &mut Vec<Value>,
    reply: &str,
    source: &Value,
    envelope: &Value,
    correlation: &str,
) {
    let (Some(app), Some(action)) = (label(&source["app"]), label(&source["action"])) else {
        return;
    };
    let body = &envelope["structuredContent"];
    if envelope["_meta"]["call_id"] != correlation
        || envelope["isError"] != false
        || body["ok"] == false
        || body.get("error").is_some()
    {
        return;
    }
    let mut push = |receipt: Value| {
        if receipts.len() < 8 && !receipts.contains(&receipt) {
            receipts.push(receipt);
        }
    };
    if body["delivery"]["scope"] == "app_exchange" && body["delivery"]["verified"] == true {
        let mut file = |v: &Value| {
            let (Some(path), Some(bytes), Some(hash)) = (
                v["path"].as_str(),
                v["sizeBytes"].as_u64(),
                v["sha256"].as_str(),
            ) else {
                return;
            };
            if v["kind"] != "file"
                || path.len() > 384
                || path.contains(['\\', ':', '?', '#'])
                || path.chars().any(char::is_control)
                || path.split('/').any(|p| matches!(p, "" | "." | ".."))
                || !reply.contains(path)
                || hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return;
            }
            push(
                json!({"kind":"file","app":app,"action":action,"scope":"app_exchange","verified_by_app":true,
                "path":path,"sizeBytes":bytes,"sha256":hash}),
            );
        };
        file(&body["file"]);
        if let Some(map) = body["files"].as_object() {
            map.values().take(16).for_each(file)
        } else if let Some(list) = body["files"].as_array() {
            list.iter().take(16).for_each(file)
        }
    }
    // Only identify read-back records marked current. Never copy their body.
    let record = &body["record"];
    if let (Some(reference), Some(revision)) = (label(&record["ref"]), label(&record["revision"]))
        && record["current"] == true
        && reply.contains(reference)
    {
        push(
            json!({"kind":"record","app":app,"action":action,"ref":reference,"revision":revision,"current_at_read":true}),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Value {
        json!({"isError":false,"_meta":{"call_id":"c1"},"structuredContent":{
            "ok":true,"delivery":{"scope":"app_exchange","verified":true},
            "files":{"csv":{"kind":"file","sizeBytes":7,"sha256":"e".repeat(64),"path":"exports/file.csv","extra":"private"}},
            "record":{"ref":"job-127","revision":"4","current":true,"content":"private"}
        }})
    }
    #[test]
    fn track_only_exposes_correlated_receipts_from_original_handoff() {
        let db = Store::open(":memory:").unwrap();
        db.tx(|c| {
            let event=create(c,"o","event","e1",None,json!({"source":"remote-agent","type":"agent.dispatch","caller_agent_id":"manager","agent_id":"author"}))?;
            create(c,"o","delivery","del",Some("e1"),json!({"event_id":"e1","run_id":"r1"}))?;
            create(c,"o","run","r1",None,json!({"input":event,"agent_id":"author","status":"completed","delivery_id":"del"}))?;
            for (id,parent,status,issuer) in [("1","r1","completed","report"),("2","r1","failed","failed"),("3","r2","completed","other")]{
                create(c,"o","tool_call",id,Some(parent),json!({"status":status,"oi_call_id":"c1",
                    "binding":{"source":{"app":issuer,"action":"save"}},"arguments":{"key":"private"},"result":fixture()}))?;
            }
            Ok(())
        }).unwrap();
        let original =
            json!({"run_id":"r1","operation_id":"del","result":"exports/file.csv and job-127"});
        let mut reply = original.clone();
        db.attach_delivery_evidence("o", "someone", &mut reply)
            .unwrap();
        assert_eq!(reply, original);
        db.attach_delivery_evidence("o", "manager", &mut reply)
            .unwrap();
        let items = reply["delivery_evidence"]["receipts"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|v| v["app"] == "report"));
        assert_eq!(items[0]["sizeBytes"], 7);
        assert_eq!(items[1]["ref"], "job-127");
        assert!(!reply.to_string().contains("private"));
        let mut tracked = json!({"run_id":"r1","output":"exports/file.csv"});
        db.attach_delivery_evidence("o", "manager", &mut tracked)
            .unwrap();
        assert_eq!(
            tracked["delivery_evidence"]["receipts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn delegated_evidence_follows_only_the_host_recorded_reply() {
        let db = Store::open(":memory:").unwrap();
        db.tx(|c| {
            let input = create(
                c,
                "o",
                "event",
                "e",
                None,
                json!({"source":"remote-agent",
                "type":"agent.dispatch","caller_agent_id":"manager","agent_id":"author"}),
            )?;
            create(
                c,
                "o",
                "delivery",
                "dispatch",
                Some("e"),
                json!({"event_id":"e","run_id":"first","reply_delivery_id":"reply"}),
            )?;
            create(
                c,
                "o",
                "run",
                "first",
                None,
                json!({"input":input,"agent_id":"author",
                "status":"completed","delivery_id":"dispatch","transferred_to":"report"}),
            )?;
            for (did, rid) in [("reply", "final"), ("internal", "sibling")] {
                create(
                    c,
                    "o",
                    "delivery",
                    did,
                    Some("e"),
                    json!({
                    "event_id":"e","run_id":rid,"transferred_from_run_id":"first"}),
                )?;
                create(
                    c,
                    "o",
                    "run",
                    rid,
                    None,
                    json!({
                    "input":{"id":"e","type":"matter.transfer","source":"loom"},
                    "agent_id":"author","status":"completed","delivery_id":did,
                    "matter_id":"report","transferred_from_run_id":"first"}),
                )?;
            }
            for rid in ["first", "final", "sibling"] {
                create(
                    c,
                    "o",
                    "tool_call",
                    rid,
                    Some(rid),
                    json!({"status":"completed","oi_call_id":"c1",
                    "binding":{"source":{"app":rid,"action":"save"}},"result":fixture()}),
                )?;
            }
            Ok(())
        })
        .unwrap();
        let tracked = |actor: &str, rid: &str, operation: Option<&str>| {
            let mut result = json!({"run_id":rid,"operation_id":operation,"result":"exports/file.csv and job-127"});
            db.attach_delivery_evidence("o", actor, &mut result)
                .unwrap();
            result
        };
        for operation in [Some("dispatch"), None] {
            let out = tracked("manager", "final", operation);
            let items = out["delivery_evidence"]["receipts"].as_array().unwrap();
            assert_eq!(items.len(), 2);
            assert!(items.iter().all(|r| r["app"] == "final"));
            assert!(!out.to_string().contains("private"));
        }
        for (actor, rid, operation) in [
            ("manager", "first", "dispatch"),
            ("manager", "sibling", "dispatch"),
            ("manager", "final", "reply"),
            ("other", "final", "dispatch"),
        ] {
            assert!(
                tracked(actor, rid, Some(operation))
                    .get("delivery_evidence")
                    .is_none()
            );
        }
    }

    #[test]
    fn paths_and_records_need_explicit_proof_and_recipient_disclosure() {
        let issuer = json!({"app":"media","action":"publish"});
        for (pointer, value) in [
            ("/_meta/call_id", json!("other")),
            ("/isError", json!(true)),
            ("/structuredContent/delivery/verified", json!(false)),
            (
                "/structuredContent/files/csv/path",
                json!("../exports/file.csv"),
            ),
            ("/structuredContent/files/csv/path", json!("hidden.csv")),
            ("/structuredContent/files/csv/sha256", json!("unknown")),
            ("/structuredContent/delivery/scope", json!("unknown")),
        ] {
            let mut data = fixture();
            *data.pointer_mut(pointer).unwrap() = value;
            let mut out = vec![];
            append(&mut out, "../exports/file.csv", &issuer, &data, "c1");
            assert!(out.is_empty(), "{pointer}");
        }
    }
}
