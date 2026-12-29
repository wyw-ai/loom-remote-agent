use jsonschema::ValidationError;
use serde_json::{Value, json};

/// Use the public schema location, never the rejected value or unrecognised keys.
pub(super) fn argument_failure(error: &ValidationError<'_>) -> String {
    use jsonschema::error::ValidationErrorKind::*;
    let reason = match &error.kind {
        Maximum { .. }
        | Minimum { .. }
        | ExclusiveMaximum { .. }
        | ExclusiveMinimum { .. }
        | MaxLength { .. }
        | MinLength { .. }
        | MaxItems { .. }
        | MinItems { .. }
        | Required { .. }
        | Type { .. } => error.masked().to_string(),
        _ => "check the tool parameters".to_owned(),
    };
    format!(
        "INVALID_ARGUMENT: arguments do not match tool schema at {}: {reason}",
        error.schema_path
    )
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
            "Do not retry this call in Lua. For direct=true, call the exact name as a top-level function on the next request. If unsure, use top-level search_tools when offered. For Lua tools, check the exact name with tools.search or tools.describe before using tools.call or tools.parallel. Check the Session selection if needed.".into()
        }
        "INVALID_ARGUMENT" if error["code"] == "PROGRAM_ERROR" => {
            "Check tools.describe(name).input_schema before calling again. If arguments is required, use {arguments={key='value'}} with all app fields inside, even for {arguments={}}. Only the routing target goes outside.".into()
        }
        "INVALID_ARGUMENT" | "INVALID_ARGUMENTS" => range(message).unwrap_or_else(|| {
            "Check parameter names, types and limits against the tool schema.".into()
        }),
        "PROGRAM_ERROR" if message.contains("tools.parallel expects") => {
            "Pass one array of {id=tool_name,args={}} to tools.parallel. Copy the exact name from tools.search into id for every call. Repeated IDs are allowed.".into()
        }
        "PROGRAM_ERROR" if message.starts_with("syntax error:") => {
            "Use Lua, e.g. local rows = tools.search('keyword') return rows. Use key=value in tables. Use t['end'] or {['end']=value} for reserved words.".into()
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
    fn delegate_rejections_keep_the_actionable_code_without_private_details() {
        for (code, hint) in [
            ("INVALID_ARGUMENT", "arguments={"),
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
                    .contains("Session selection")
            );
            assert!(!out.to_string().contains("secret"));
        }
        let denied = model_result(
            &json!({"code":"PROGRAM_ERROR","message":"request failed: \"FORBIDDEN\""}),
        );
        assert!(denied.to_string().contains("FORBIDDEN"));
        assert!(!denied.to_string().contains("Session selection"));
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
