//! Hints for the Lua directory and syntax errors. Only public field names and
//! known Lua tokens may enter a hint, never values, examples or source text.
use serde_json::Value;

const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

fn key_syntax(word: &str) -> String {
    format!("{{['{word}']=v}} or args['{word}']=v")
}

fn field_path(path: &str, name: &str) -> Option<String> {
    if name.is_empty()
        || name.len() > 48
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(
        if KEYWORDS.contains(&name) || name.as_bytes()[0].is_ascii_digit() || name.contains('-') {
            format!("{path}['{name}']")
        } else if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}.{name}")
        },
    )
}

pub(super) fn syntax_error(message: &str) -> String {
    if let Some((_, token)) = message
        .lines()
        .next()
        .and_then(|line| line.rsplit_once(" near '"))
        && let Some(word) = token.strip_suffix('\'')
        && KEYWORDS.contains(&word)
    {
        return format!(
            "'{word}' is reserved in Lua. For a table key use {}. Choose another name for a variable.",
            key_syntax(word)
        );
    }
    "Use Lua 5.4, e.g. local rows = tools.search('keyword') return rows. No JavaScript const, await or ??. Use key=value in tables. For reserved keys use {['until']=v}, args['until']=v or t['end'].".into()
}

// Search returns up to 30 descriptions. Bound both the traversal of untrusted
// schemas and the added text. Keep hints ahead of long or shortened app docs.
#[derive(Default)]
struct Hint<'a> {
    visited: usize,
    required: String,
    omitted: bool,
    keywords: Vec<&'a str>,
}

impl<'a> Hint<'a> {
    fn keyword(&mut self, name: &'a str) {
        if KEYWORDS.contains(&name) && !self.keywords.contains(&name) {
            self.keywords.push(name);
        }
    }

    fn visit(&mut self, schema: &'a Value, path: Option<&str>, depth: usize) {
        self.visited += 1;
        let properties = &schema["properties"];
        let required = schema["required"].as_array().map_or(&[][..], Vec::as_slice);
        // Only propagate requirements along mandatory object fields. A field
        // in an optional object or one alternative is not required at the root.
        if let Some(path) = path {
            for field in required {
                let Some(name) = field.as_str().filter(|s| properties.get(*s).is_some()) else {
                    self.omitted = true;
                    break;
                };
                self.keyword(name);
                let Some(key) =
                    field_path(path, name).filter(|key| self.required.len() + key.len() + 2 <= 96)
                else {
                    self.omitted = true;
                    break;
                };
                if !self.required.is_empty() {
                    self.required.push_str(", ");
                }
                self.required.push_str(&key);
            }
        }
        if depth >= 8 {
            return;
        }
        if let Some(fields) = properties.as_object() {
            for (name, child) in fields {
                if self.visited >= 128 {
                    break;
                }
                self.keyword(name);
                let nested = path
                    .filter(|_| {
                        !self.omitted
                            && child["type"] == "object"
                            && required.iter().any(|v| v == name)
                    })
                    .and_then(|p| field_path(p, name));
                self.visit(child, nested.as_deref(), depth + 1);
            }
        }
        for key in [
            "items",
            "additionalProperties",
            "allOf",
            "oneOf",
            "anyOf",
            "prefixItems",
            "then",
            "else",
        ] {
            if self.visited >= 128 {
                break;
            }
            match &schema[key] {
                field @ Value::Object(_) => self.visit(field, None, depth + 1),
                Value::Array(parts) => {
                    for part in parts {
                        if self.visited >= 128 {
                            break;
                        }
                        self.visit(part, None, depth + 1);
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn description(schema: &Value, original: String, wrapped: bool) -> String {
    let mut hint = Hint::default();
    hint.visit(schema, Some(""), 0);
    let mut prefix = String::new();
    if let Some(first) = hint.keywords.first() {
        prefix.push_str(&format!("Lua {}. ", key_syntax(first)));
        for word in hint.keywords.iter().skip(1).take(3) {
            prefix.push_str(&format!("Use ['{word}']. "));
        }
    }
    if !hint.required.is_empty() && !(wrapped && hint.required == "arguments") {
        prefix.push_str(&format!("Required {}. ", hint.required));
    }
    if hint.omitted {
        prefix.push_str("See full input_schema. ");
    }
    prefix + &original
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn all_lua_keywords_have_valid_constructor_and_assignment_forms() {
        let lua = mlua::Lua::new();
        assert_eq!(KEYWORDS.len(), 22);
        for word in KEYWORDS {
            let schema = json!({"properties":{(*word):{"type":"integer"}}});
            let hint = description(&schema, String::new(), false);
            let syntax = key_syntax(word);
            let (make, set) = syntax.split_once(" or ").unwrap();
            assert!(hint.contains(&syntax) && !hint.contains("Required"));
            let program = format!("local v=1 local args={make} v=2 {set} return args['{word}']");
            assert_eq!(lua.load(program).eval::<i32>().unwrap(), 2);
            // Lua can parse e.g. false as an expression in a constructor,
            // reporting only the subsequent '='. Dot access names the token.
            let err = lua
                .load(format!("args.{word}=1"))
                .into_function()
                .unwrap_err()
                .to_string();
            assert!(syntax_error(&err).contains(&syntax), "{err}");
        }
    }

    #[test]
    fn object_paths_preserve_brackets_and_optional_fields_stay_optional() {
        let schema = json!({
            "properties":{
                "local":{"type":"object","required":["user-id"],"properties":{"user-id":{}}},
                "rows":{"type":"array","items":{"properties":{"if":{}}, "required":["if"]}},
                "options":{"type":"object","properties":{"secret":{}},"required":["secret"]}
            },
            "required":["local"],
            "oneOf":[{"properties":{"end":{}},"required":["end"]},{}],
            "examples":[{"properties":{"repeat":{}}}]
        });
        let hint = description(&schema, String::new(), false);
        assert!(hint.contains("Required ['local'], ['local']['user-id']."));
        assert!(hint.contains("['if']") && hint.contains("['end']"));
        assert!(!hint.contains("secret") && !hint.contains("repeat"));
    }

    #[test]
    fn untrusted_schema_text_and_large_field_lists_do_not_expand_the_hint() {
        let mut schema = json!({"required":["unknown","unsafe'\nkey"], "properties":{
            "unsafe'\nkey":{"default":"secret"},"ok":{"description":"secret","enum":["secret"]}
        }});
        assert_eq!(
            description(&schema, String::new(), false),
            "See full input_schema. "
        );
        schema["required"] = json!([]);
        assert_eq!(description(&schema, "plain".into(), false), "plain");
        for i in 0..500 {
            let name = format!("field_{i}");
            schema["properties"][&name] = json!({"type":"integer"});
            schema["required"].as_array_mut().unwrap().push(json!(name));
        }
        let hint = description(&schema, String::new(), false);
        assert!(
            hint.len() <= 240 && hint.contains("field_0") && hint.contains("See full input_schema")
        );
        assert!(!hint.contains("secret") && !hint.contains("field_499"));
    }
}
