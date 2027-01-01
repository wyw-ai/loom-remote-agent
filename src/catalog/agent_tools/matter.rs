//! Extend only the local, Matter-mode signatures. Published OI actions keep
//! their own authorization scopes and cannot impersonate a receiving Run.
use super::*;
use crate::store::matter::descriptor;

fn keys(properties: &Value) -> Value {
    json!({"enum":properties.as_object().unwrap().keys().collect::<Vec<_>>()})
}

/// Share property definitions across variants, but reject parameters belonging
/// to a different destination (e.g. a Session ID on a Matter transfer).
pub(super) fn extend(action: &str, schema: &mut Value) {
    let hint = match action {
        "inspect" => {
            " For your own matters use resource=matter, view=list, get (matter_id or current), inbox, usage (tokens and cache across sessions), or watches (subscriptions and receipts). For self-wakeup and immediately after loading a publisher inspect resource=agent,target=self,view=ingress with optional query. This consumer catalog confirms event availability. For authoring read oi.docs app=oi doc=publish-events."
        }
        "preview" => {
            " For future OI events claim your Matter, inspect view=ingress, then resource=matter, operation=watch_event, desired={connection,instance_ref,event,purpose,once:true,code:'return function(event) ... end',samples:[payload]}. Lua returns 'ignore', 'collect' or 'wake'. Enforce every condition in code, including WHO or WHICH item. Test a different item meeting all other conditions, plus threshold boundaries. Check decisions before applying."
        }
        "dispatch" => {
            " For your own matters omit target/session_id/content. Use operation=start_matter with title, goal and evidence_refs ([] if none). Default placement=current claims this conversation. Use separate for an additional subject in the same request. Use forward_to_matter with matter_id and instruction for a follow-up. For transfers give event_id if multiple inputs. Coordinate follow-up with the recipient, avoid repeating work or messages. Each Matter can choose when, whom and how to contact."
        }
        "control" => {
            " For this matter use only operation=set_matter_status and status, omit IDs and revision. To change a different matter provide matter_id and its current expected_revision. For set_matter_model include both and model (null to inherit next Run). Use pull_messages after tool results. Manage a watch via pause_watch, resume_watch or stop_watch with watch_id and expected_revision."
        }
        "track" => {
            " To check your Matter transfer use only matter_id and event_id. Acceptance confirms delivery only."
        }
        _ => return,
    };
    let initiative = match action {
        "inspect" => " Check your review rhythm via resource=matter view=initiative.",
        "dispatch" => {
            " For concrete work set completion_condition. Private main Matter can resume_matter with matter_id, expected_revision and instruction for unfinished work marked needs_review."
        }
        "control" => {
            " Status and report are internal. Send any answer you owe before completing, waiting or arranging. To end this Run and continue unfinished work on your own call operation=arrange with next and optional after_seconds (0 by default), report (internal progress). For your own review rhythm use operation=review with expected_revision from inspect initiative and earliest_minutes, latest_minutes."
        }
        _ => "",
    };
    schema["description"] = format!(
        "{}{hint}{initiative}",
        schema["description"].as_str().unwrap()
    )
    .into();
    let mut original = json!({"propertyNames":keys(&schema["properties"])});
    for key in ["resource", "operation"] {
        if let Some(definition) = schema["properties"].get(key) {
            original["properties"][key] = definition.clone();
        }
    }
    for key in ["required", "oneOf"] {
        if let Some(value) = schema.as_object_mut().unwrap().remove(key) {
            original[key] = value;
        }
    }
    let mut alternatives = vec![original];
    let mut add = |mut props: Value, required: Value, selectors: Value| {
        let mut variant = json!({"required":required});
        for (key, def) in props.as_object().unwrap() {
            if schema["properties"].get(key).is_none() {
                schema["properties"][key] = def.clone();
            }
        }
        // Expose the union of choices to providers that show flat hints.
        for (key, value) in selectors.as_object().unwrap() {
            let field = &mut schema["properties"][key];
            if field.is_null() {
                *field = json!({"type":"string","enum":[]});
            }
            if let Some(choices) = field.get_mut("enum").and_then(Value::as_array_mut)
                && !choices.contains(value)
            {
                choices.push(value.clone());
            }
            props[key] = json!({});
            variant["properties"][key] = json!({"const":value});
        }
        variant["propertyNames"] = keys(&props);
        alternatives.push(variant);
    };
    let id = json!({"type":"string","minLength":1});
    match action {
        "preview" => {
            add(
                json!({"desired":{}}),
                json!(["resource", "operation", "desired"]),
                json!({"resource":"matter","operation":"watch_event"}),
            );
        }
        "inspect" => {
            add(
                json!({}),
                json!(["resource", "view"]),
                json!({"resource":"matter","view":"initiative"}),
            );
            for view in ["usage", "watches"] {
                add(
                    json!({"matter_id":id}),
                    json!(["resource", "view"]),
                    json!({"resource":"matter","view":view}),
                );
            }
            add(
                json!({"query":{},"cursor":{},"limit":{}}),
                json!(["resource"]),
                json!({"resource":"matter","view":"list"}),
            );
            add(
                json!({"matter_id":id}),
                json!(["resource", "view"]),
                json!({"resource":"matter","view":"get"}),
            );
            add(
                descriptor("inbox_status")["input_schema"]["properties"].take(),
                json!(["resource", "view"]),
                json!({"resource":"matter","view":"inbox"}),
            );
        }
        "dispatch" => {
            add(
                json!({"matter_id":id,"expected_revision":{"type":"integer","minimum":1},"instruction":id}),
                json!(["operation", "matter_id", "expected_revision", "instruction"]),
                json!({"operation":"resume_matter"}),
            );
            for name in ["start_matter", "forward_to_matter"] {
                let mut input = descriptor(name)["input_schema"].take();
                let required = input["required"].as_array_mut().unwrap();
                required.retain(|key| key != "event_id");
                required.push(json!("operation"));
                add(
                    input["properties"].take(),
                    input["required"].take(),
                    json!({"operation":name}),
                );
            }
        }
        "control" => {
            add(
                json!({"next":id,"after_seconds":{"type":"integer","minimum":0,"maximum":31536000},"report":id,"completion_condition":id}),
                json!(["operation", "next"]),
                json!({"operation":"arrange"}),
            );
            let minutes = json!({"type":"integer","minimum":1,"maximum":10080});
            add(
                json!({"expected_revision":{"type":"integer","minimum":0},"earliest_minutes":minutes,"latest_minutes":minutes}),
                json!([
                    "operation",
                    "expected_revision",
                    "earliest_minutes",
                    "latest_minutes"
                ]),
                json!({"operation":"review"}),
            );
            for op in ["pause_watch", "resume_watch", "stop_watch"] {
                add(
                    json!({"watch_id":id,"expected_revision":{"type":"integer","minimum":1}}),
                    json!(["operation", "watch_id", "expected_revision"]),
                    json!({"operation":op}),
                );
            }
            for name in ["set_matter_model", "pull_messages"] {
                let mut input = descriptor(name)["input_schema"].take();
                input["required"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("operation"));
                add(
                    input["properties"].take(),
                    input["required"].take(),
                    json!({"operation":name}),
                );
            }
            add(
                json!({"matter_id":id,"expected_revision":{},"status":{"type":"string","enum":["active","waiting_user","waiting_event","completed","paused"]}}),
                json!(["operation", "status"]),
                json!({"operation":"set_matter_status"}),
            );
            alternatives.last_mut().unwrap()["dependentRequired"] =
                json!({"matter_id":["expected_revision"]});
        }
        "track" => add(
            json!({"matter_id":id,"event_id":id}),
            json!(["matter_id", "event_id"]),
            json!({}),
        ),
        _ => unreachable!(),
    }
    schema["oneOf"] = json!(alternatives);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(action: &str, mode: bool, args: Value) -> bool {
        let tool = super::super::descriptor(&format!("remote_agent.{action}"), mode);
        jsonschema::validator_for(&tool["input_schema"])
            .unwrap()
            .is_valid(&args)
    }

    #[test]
    fn matter_variants_are_local_and_destinations_do_not_mix() {
        for (action, args) in [
            ("inspect", json!({"resource":"matter","view":"initiative"})),
            (
                "dispatch",
                json!({"operation":"resume_matter","matter_id":"m","expected_revision":2,"instruction":"verify"}),
            ),
            (
                "control",
                json!({"operation":"review","expected_revision":0,"earliest_minutes":10,"latest_minutes":60}),
            ),
            (
                "control",
                json!({"operation":"arrange","next":"verify","after_seconds":0}),
            ),
            ("inspect", json!({"resource":"matter","view":"watches"})),
            ("inspect", json!({"resource":"matter","view":"usage"})),
            (
                "preview",
                json!({"resource":"matter","operation":"watch_event","desired":{"event":"ready"}}),
            ),
            (
                "control",
                json!({"operation":"pause_watch","watch_id":"w","expected_revision":1}),
            ),
            ("inspect", json!({"resource":"matter"})),
            (
                "inspect",
                json!({"resource":"matter","view":"inbox","filter":"marked","seqs":[1]}),
            ),
            (
                "inspect",
                json!({"resource":"matter","view":"get","matter_id":"m"}),
            ),
            (
                "dispatch",
                json!({"operation":"start_matter","title":"Report","goal":"Read","evidence_refs":[]}),
            ),
            (
                "dispatch",
                json!({"operation":"forward_to_matter","matter_id":"m","instruction":"Read"}),
            ),
            (
                "control",
                json!({"operation":"set_matter_status","status":"waiting_event"}),
            ),
            (
                "control",
                json!({"operation":"set_matter_model","matter_id":"m","expected_revision":1,"model":null}),
            ),
            (
                "control",
                json!({"operation":"pull_messages","snapshot":"s","seqs":[1]}),
            ),
            ("track", json!({"matter_id":"m","event_id":"e"})),
        ] {
            assert!(accepts(action, true, args.clone()), "{action} {args}");
            assert!(!accepts(action, false, args.clone()), "{action} {args}");
            let mut other = args;
            other["target"] = json!("other");
            assert!(!accepts(action, true, other.clone()), "{action} {other}");
        }
        for (action, args) in [
            (
                "inspect",
                json!({"resource":"matter","view":"inbox","matter_id":"m"}),
            ),
            (
                "dispatch",
                json!({"operation":"start_matter","content":"mixed","session_id":"s","title":"x","goal":"y","evidence_refs":[]}),
            ),
            (
                "dispatch",
                json!({"operation":"forward_to_matter","matter_id":"m"}),
            ),
            (
                "control",
                json!({"operation":"set_matter_status","status":"pending"}),
            ),
            (
                "control",
                json!({"operation":"set_matter_status","status":"paused","matter_id":"m"}),
            ),
            ("control", json!({"operation":"pull_messages","run_id":"r"})),
            (
                "track",
                json!({"matter_id":"m","event_id":"e","operation_id":"r"}),
            ),
        ] {
            assert!(!accepts(action, true, args.clone()), "{action} {args}");
        }
        for (action, args) in [
            (
                "inspect",
                json!({"resource":"capability","view":"discover"}),
            ),
            (
                "dispatch",
                json!({"target":"other","content":"read","occasion_key":["shop","a"]}),
            ),
            ("dispatch", json!({"session_id":"s","content":"continue"})),
            ("control", json!({"operation":"stop","run_id":"r"})),
            ("track", json!({"operation_id":"r","wait":true})),
        ] {
            for mode in [false, true] {
                assert!(
                    accepts(action, mode, args.clone()),
                    "{action} {mode} {args}"
                );
            }
        }
    }
}
