use jsonschema::ValidationError;
use serde_json::{Value, json};

// Only repeat short, public schema choices. Large directories (e.g. targets)
// must be inspected on demand, never copied into every failure.
fn choices(options: &Value) -> Option<String> {
    let values = options.as_array()?;
    if values.is_empty()
        || values.len() > 12
        || !values.iter().all(|v| {
            v.is_boolean()
                || v.is_number()
                || v.as_str().is_some_and(|s| {
                    !s.is_empty()
                        && s.len() <= 48
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
                })
        })
    {
        return None;
    }
    let text = options.to_string();
    (text.len() <= 256).then_some(text)
}

/// Use the public schema location, never the rejected value or unrecognised keys.
pub(super) fn argument_failure(error: &ValidationError<'_>) -> String {
    use jsonschema::error::ValidationErrorKind::*;
    let reason = match &error.kind {
        Enum { options } => choices(options).map_or_else(
            || "check the allowed values in the tool schema".into(),
            |values| format!("use one of {values} (case sensitive)"),
        ),
        Maximum { .. }
        | Minimum { .. }
        | ExclusiveMaximum { .. }
        | ExclusiveMinimum { .. }
        | MaxLength { .. }
        | MinLength { .. }
        | MaxItems { .. }
        | MinItems { .. }
        | Type { .. } => error.masked().to_string(),
        Required { .. } => format!(
            "{}. Check all required fields in this tool's schema, including nested fields.",
            error.masked()
        ),
        _ => "check the tool parameters".to_owned(),
    };
    format!(
        "INVALID_ARGUMENT: arguments do not match tool schema at {}: {reason}",
        error.schema_path
    )
}

/// A worker may narrow a constraint at runtime. Match every hint against
/// this call's exact public descriptor, including during delegated replay.
/// Never forward arbitrary messages, values, or diagnostic paths.
pub(super) fn call_failure(call: &Value) -> Value {
    let error = &call["error"];
    let mut result = model_result(error);
    if !matches!(
        error["code"].as_str(),
        Some("INVALID_ARGUMENT" | "INVALID_ARGUMENTS")
    ) {
        return result;
    }
    let details = &error["details"];
    let Some(name) = details["field"].as_str().filter(|name| {
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }) else {
        return result;
    };
    let Some(field) = call["directory"]
        .as_array()
        .and_then(|d| d.iter().find(|t| t["id"] == call["tool_id"]))
        .and_then(|t| t["input_schema"]["properties"].get(name))
        .filter(|f| f.is_object())
    else {
        return result;
    };
    let message = match details["constraint"].as_str() {
        Some("required") => format!("Supply the required field {name}."),
        Some("enum") => {
            let array = field["type"] == "array";
            let allowed = &details["allowed"];
            let declared = if array {
                &field["items"]["enum"]
            } else {
                &field["enum"]
            };
            let (Some(text), Some(values)) = (choices(allowed), declared.as_array()) else {
                return result;
            };
            if !allowed
                .as_array()
                .unwrap()
                .iter()
                .all(|v| values.contains(v))
            {
                return result;
            }
            let label = if array { " items" } else { "" };
            format!("For {name}{label} this instance accepts only {text} (case sensitive).")
        }
        _ => return result,
    };
    result["error"]["message"] = message.into();
    result
}

// Only these short, structured validation messages can be reconstructed
// without copying caller data, credentials or stack traces into the prompt.
fn range(message: &str) -> Option<String> {
    let (field, limits) = message.split_once(" must be between ")?;
    if field.is_empty()
        || field.len() > 64
        || !field
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let (lo, hi) = limits.split_once(" and ")?;
    let (lo, hi) = (lo.parse::<i64>().ok()?, hi.parse::<i64>().ok()?);
    Some(format!("{field} must be between {lo} and {hi}"))
}

/// ToolCall retains the original receipt for audit. The model only needs
/// diagnostic codes and guidance that does not quote arbitrary remote errors.
pub(in crate::engine) fn model_result(error: &Value) -> Value {
    if let Some(text) = error.as_str() {
        return json!({"error":text});
    }
    let code = error["code"].as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    });
    let Some(code) = code else {
        return json!({"error":"tool failed"});
    };
    let message = error["message"].as_str().unwrap_or_default();
    let code = if code == "PROGRAM_ERROR" {
        [
            "TOOL_NOT_IN_DIRECTORY",
            "TARGET_REQUIRED",
            "INVALID_TARGET",
            "INVALID_ARGUMENT",
            "INVALID_ARGUMENTS",
            "DELEGATE_DENIED",
            "BUSY",
        ]
        .into_iter()
        .find(|c| message.starts_with(&format!("request failed: \"{c}\"")))
        .unwrap_or(code)
    } else {
        code
    };
    let hint = match code {
        "INVALID_TARGET"|"TARGET_REQUIRED"=>"Choose an exact routing target from the tool schema. Ask if the destination is unclear. When arguments is required, the app's own target belongs inside arguments.".into(),
        "DELEGATE_DENIED" => "Stop retrying this delegation. Check the current authorization and available operations. If the result is optional, continue with the evidence already obtained. Otherwise report what is missing.".into(),
        "BUSY" => "Another operation is in progress. Check its status first. Serialize requests for the same resource and avoid repeating a submitted change.".into(),
        "TOOL_NOT_IN_DIRECTORY" => {
            "Do not retry this call in Lua. For direct=true, call the exact name as a top-level function on the next request. If unsure, use top-level search_tools when offered. For Lua tools, check the exact name with tools.search or tools.describe before using tools.call or tools.parallel. Check the Agent tool settings if needed.".into()
        }
        "INVALID_ARGUMENT" | "INVALID_ARGUMENTS" if error["code"] == "PROGRAM_ERROR" => {
            "Check tools.describe(name).input_schema and supply all required fields before calling again. If arguments is required, use {arguments={key='value'}} with all app fields inside, even for {arguments={}}. Only the routing target goes outside.".into()
        }
        "INVALID_ARGUMENT" | "INVALID_ARGUMENTS" => range(message).unwrap_or_else(|| {
            "Check parameter names, types and limits against the tool schema.".into()
        }),
        "PROGRAM_ERROR" if message.contains("tools.parallel expects") => {
            "Pass one array of {id=tool_name,args={}} to tools.parallel. Copy the exact name from tools.search into id for every call. Repeated IDs are allowed.".into()
        }
        "PROGRAM_ERROR" if message.starts_with("syntax error:") => {
            crate::engine::lua_hints::syntax_error(message)
        }
        "PROGRAM_ERROR" if message.starts_with("request failed: \"FORBIDDEN\"") => {
            "FORBIDDEN. Verify the delegated tool name and permissions before retrying.".into()
        }
        "PROGRAM_ERROR" if message.contains("invalid type: byte array") => {
            "Return valid UTF-8. string.sub cuts bytes and can split a character. For characters 1 through 500 of s use: local i,j=utf8.offset(s,1),utf8.offset(s,501) return i and s:sub(i,j and j-1 or -1) or ''. Or page the source by cursor.".into()
        }
        "PROGRAM_ERROR" if message.contains("(global 'print')") => {
            "print is unavailable. Use return to send the result, e.g. return {items=rows}. Check earlier tool calls before repeating any change.".into()
        }
        "PROGRAM_ERROR" if message.contains("(global 'os')") || message.contains("tools.sleep ") => {
            format!("No os library. {} Return the pending ID and resume checking it before submitting another change.", crate::engine::LUA_SLEEP_HINT)
        }
        "PROGRAM_ERROR" if message.contains("nil value") && message.contains("read_note") => {
            "If read_note is in tools.search, use tools.call('read_note', {note_ref=ref}). For the next page pass only note_ref and cursor.".into()
        }
        "PROGRAM_ERROR" if message.contains("nil value") && message.contains("write_note") => {
            "If write_note is in tools.search, use tools.call('write_note', {description='...', body='...'}).".into()
        }
        "PROGRAM_ERROR" if message.contains("nil value") && message.contains("structuredContent") => {
            "Check r.error first. Return r.error on failure, or r.note_ref for a large result. Only index r.structuredContent when it is a table.".into()
        }
        "PROGRAM_ERROR" if message.contains("(global 'pcall')") => {
            "pcall is unavailable. Check type(v) before indexing. Use tools.parallel for independent calls and inspect each result for errors.".into()
        }
        "PROGRAM_ERROR" if message.contains("(global 'json')") => {
            "No Lua JSON library. Return structured values directly or search text with string.find(text, literal, 1, true).".into()
        }
        "PROGRAM_ERROR"
            if ["nil value", "nil)", "userdata", "got nil", "got null"]
                .iter()
                .any(|kind| message.contains(*kind)) =>
        {
            "Return tables directly, e.g. return tools.describe('name') or return {items=rows}. Avoid concatenating optional fields. Check for errors and use type(v)=='string' before string operations or type(v)=='table' before indexing. JSON null can be truthy.".into()
        }
        "PROGRAM_ERROR" => "Lua execution failed. Check the program and tool arguments.".into(),
        "BINDING_CHANGED" => "Refresh tools and verify the current name and parameters.".into(),
        _ => "Tool request failed. Check the error code before retrying.".into(),
    };
    json!({"error":{"code":code,"message":hint}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_hints_are_bounded_and_scoped_to_the_call() {
        let schema = json!({"type":"object","properties":{"modes":{"type":"array","items":{"enum":["fast","full"]}}}});
        let validator = jsonschema::validator_for(&schema).unwrap();
        let input = json!({"modes":["private-input"]});
        let reason = argument_failure(&validator.validate(&input).unwrap_err());
        assert!(reason.contains("modes") && reason.contains("fast") && !reason.contains("private"));
        let mut call = json!({"tool_id":"export","directory":[{"id":"export","input_schema":schema}],
            "error":{"code":"INVALID_ARGUMENT","message":"private stack",
                "details":{"field":"modes","constraint":"enum","allowed":["fast"],"token":"private"}}});
        let hint = call_failure(&call).to_string();
        assert!(
            hint.contains("modes")
                && hint.contains("fast")
                && !hint.contains("full")
                && !hint.contains("private")
        );
        for invalid in [json!(["private"]), json!({"private":1}), json!([])] {
            call["error"]["details"]["allowed"] = invalid;
            assert_eq!(call_failure(&call), model_result(&call["error"]));
        }
        call["error"]["details"] = json!({"field":"unknown","constraint":"required"});
        assert!(!call_failure(&call).to_string().contains("unknown"));
        assert!(choices(&json!(vec!["item"; 13])).is_none());
        assert!(choices(&json!(["free text\n"])).is_none());
    }

    #[test]
    fn lua_recovery_hints_describe_the_sandbox_without_exposing_values() {
        for (message, hint) in [
            ("attempt to index a nil value", "type(v)"),
            (
                "attempt to concatenate a nil value",
                "return tools.describe('name')",
            ),
            ("attempt to index a userdata value", "type(v)"),
            ("string expected, got nil", "type(v)"),
            (
                "attempt to call a nil value (global 'print')",
                "print is unavailable. Use return",
            ),
            (
                "attempt to call a nil value (global 'pcall')",
                "pcall is unavailable",
            ),
            (
                "attempt to index a nil value (global 'json')",
                "No Lua JSON library",
            ),
            (
                "attempt to call a nil value (global 'read_note')",
                "tools.call('read_note'",
            ),
            ("deserialize error: invalid type: byte array", "utf8.offset"),
            ("syntax error: private input", "t['end']"),
            (
                "attempt to index a nil value (global 'os')",
                "tools.sleep(1500)",
            ),
            ("tools.sleep expects a number", "remaining budget"),
            ("tools.sleep budget exhausted", "15000 ms"),
            ("request failed: \"TOOL_NOT_IN_DIRECTORY\"", "tools.search"),
        ] {
            let value = model_result(&json!({
                "code":"PROGRAM_ERROR","message":format!("{message}\nstack traceback: private")
            }));
            let guidance = value["error"]["message"].as_str().unwrap();
            assert!(guidance.contains(hint));
            assert!(!guidance.contains("private"));
        }
    }

    #[test]
    fn lua_syntax_failures_offer_only_safe_corrections() {
        for message in [
            "syntax error: src/sandbox.rs:288:1: unexpected symbol near 'until'",
            "syntax error: src/sandbox.rs:288:4: <name> expected near 'until'",
        ] {
            let error = json!({"code":"PROGRAM_ERROR","message":format!("{message}\nstack traceback: private")});
            let out = model_result(&error);
            assert_eq!(out["error"]["code"], "PROGRAM_ERROR");
            let hint = out["error"]["message"].as_str().unwrap();
            assert!(hint.contains("{['until']=v}") && hint.contains("args['until']=v"));
            assert!(!hint.contains("private") && !hint.contains("sandbox.rs"));
        }
        let out = model_result(
            &json!({"code":"PROGRAM_ERROR","message":"syntax error: near 'private'\nnear 'goto'"}),
        );
        let hint = out["error"]["message"].as_str().unwrap();
        assert!(hint.contains("local rows") && hint.contains("No JavaScript const, await or ??"));
        assert!(!hint.contains("private") && !hint.contains("goto"));
    }

    #[test]
    fn missing_fields_keep_the_failure_and_prompt_a_full_schema_check() {
        let schema = json!({"type":"object","required":["sources","from","until"]});
        let validator = jsonschema::validator_for(&schema).unwrap();
        let args = json!({"limit":5,"tag":"private"});
        let message = argument_failure(&validator.validate(&args).unwrap_err());
        assert!(message.starts_with("INVALID_ARGUMENT:") && message.contains("sources"));
        assert!(message.contains("all required fields") && !message.contains("private"));
    }

    #[test]
    fn delegate_rejections_keep_the_actionable_code_without_private_details() {
        for (code, hint) in [
            ("INVALID_ARGUMENT", "arguments={"),
            ("INVALID_ARGUMENTS", "all required fields"),
            ("INVALID_TARGET", "routing target"),
            ("TARGET_REQUIRED", "routing target"),
            ("DELEGATE_DENIED", "Stop retrying"),
            ("BUSY", "Serialize"),
        ] {
            let error = json!({"code":"PROGRAM_ERROR","message":format!("request failed: \"{code}\". private details")});
            let out = model_result(&error);
            assert_eq!(out["error"]["code"], code);
            assert!(out["error"]["message"].as_str().unwrap().contains(hint));
            assert!(!out.to_string().contains("private"));
        }
    }

    #[test]
    fn distinguishes_directory_misses_from_permission_failures() {
        for error in [
            json!({"code":"TOOL_NOT_IN_DIRECTORY","message":"secret"}),
            json!({"code":"PROGRAM_ERROR","message":"request failed: \"TOOL_NOT_IN_DIRECTORY\"\nstack traceback: secret"}),
        ] {
            let out = model_result(&error);
            assert_eq!(out["error"]["code"], "TOOL_NOT_IN_DIRECTORY");
            let message = out["error"]["message"].as_str().unwrap();
            assert!(message.contains("Do not retry this call in Lua"));
            assert!(message.contains("direct=true") && message.contains("top-level function"));
            assert!(
                out["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Agent tool settings")
            );
            assert!(!out.to_string().contains("secret"));
        }
        let denied = model_result(
            &json!({"code":"PROGRAM_ERROR","message":"request failed: \"FORBIDDEN\""}),
        );
        assert!(denied.to_string().contains("FORBIDDEN"));
        assert!(!denied.to_string().contains("Agent tool settings"));
    }

    #[test]
    fn validation_reports_public_constraint_without_input_values() {
        let validator = jsonschema::validator_for(&json!({
            "type":"object","properties":{"yield_time_ms":{"type":"integer","minimum":0,"maximum":30000}}
        })).unwrap();
        for input in [json!(60000), json!("private-token")] {
            let args = json!({"yield_time_ms":input});
            let reason = argument_failure(&validator.validate(&args).unwrap_err());
            assert!(reason.contains("yield_time_ms"));
            assert!(!reason.contains("private-token") && !reason.contains("60000"));
            if input.is_number() {
                assert!(reason.contains("30000"));
            }
        }
    }

    #[test]
    fn receipt_error_only_discloses_safe_diagnostics() {
        let error = json!({"code":"INVALID_ARGUMENT","message":"yield_time_ms must be between 0 and 30000",
            "metadata":{"token":"secret"}});
        assert_eq!(
            model_result(&error),
            json!({"error":{"code":"INVALID_ARGUMENT",
            "message":"yield_time_ms must be between 0 and 30000"}})
        );
        for code in [
            "PROGRAM_ERROR",
            "RELEASE_NOT_FOUND",
            "INVALID_ARGUMENT",
            "not a safe code: secret",
        ] {
            let error = json!({"code":code,"message":"request failed: \"FORBIDDEN\"\nstack traceback: secret","extra":"secret"});
            let out = model_result(&error);
            assert!(!out.to_string().contains("secret"));
            if code == "PROGRAM_ERROR" {
                assert!(out.to_string().contains("FORBIDDEN"));
            }
        }
        assert_eq!(
            model_result(&json!("approval denied")),
            json!({"error":"approval denied"})
        );
    }
}
