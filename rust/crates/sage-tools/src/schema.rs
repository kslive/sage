//! Argument validation + coercion against a [`ToolSpec`]'s JSON Schema. Tolerant of what small
//! models produce (quoted numbers, `"true"`, single values for arrays, JSON-encoded strings, `key?`
//! keys, common key aliases) but strict about unknown keys, types and enums. Never panics.

use serde_json::{Map, Value};

use crate::types::{ToolError, ToolSpec};

/// `name(a: string, b?: integer, …)`.
pub fn hint(spec: &ToolSpec) -> String {
    let props = spec.params["properties"].as_object().cloned().unwrap_or_default();
    let required: Vec<&str> = spec.params["required"].as_array().map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut keys: Vec<&String> = props.keys().collect();
    keys.sort_by_key(|k| (!required.contains(&k.as_str()), required.iter().position(|r| r == k)));
    let parts: Vec<String> = keys
        .into_iter()
        .map(|k| (k, &props[k.as_str()]))
        .map(|(k, v)| {
            let ty = match v.get("enum").and_then(Value::as_array) {
                Some(e) => e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("|"),
                None => match v["type"].as_str() {
                    Some("array") => format!("{}[]", v["items"]["type"].as_str().unwrap_or("any")),
                    Some(t) => t.to_string(),
                    None => "any".into(),
                },
            };
            format!("{k}{}: {ty}", if required.contains(&k.as_str()) { "" } else { "?" })
        })
        .collect();
    format!("{}({})", spec.name, parts.join(", "))
}

/// Alias key → canonical param, per tool (only applied when the alias is not itself a param).
fn aliases(tool: &str) -> &'static [(&'static str, &'static str)] {
    match tool {
        "rename" => &[("name", "new_name"), ("newname", "new_name"), ("to", "new_name"), ("new", "new_name"), ("target", "path"), ("note", "path"), ("file", "path"), ("folder", "path"), ("from", "path")],
        "move" => &[
            ("to", "to_folder"), ("folder", "to_folder"), ("destination", "to_folder"), ("dest", "to_folder"), ("tofolder", "to_folder"),
            ("target_folder", "to_folder"), ("target", "path"), ("note", "path"), ("file", "path"), ("from", "path"), ("notes", "paths"),
            ("files", "paths"),
        ],
        "read" => &[("offset", "offset_line"), ("start_line", "offset_line"), ("from_line", "offset_line"), ("line", "offset_line"), ("limit", "limit_lines"), ("lines", "limit_lines"), ("count", "limit_lines")],
        "delete" => &[("notes", "paths"), ("files", "paths"), ("targets", "paths"), ("items", "paths")],
        "find_by_date" => &[("day", "date"), ("when", "date"), ("period", "date"), ("range", "date"), ("date_from", "from"), ("date_to", "to"), ("folder", "path")],
        "search" => &[("q", "query"), ("text", "query"), ("term", "query"), ("keywords", "query"), ("folder", "path"), ("in", "path"), ("tag", "tags")],
        "create_note" => &[("text", "content"), ("body", "content"), ("markdown", "content"), ("name", "path"), ("title", "path"), ("file", "path"), ("note", "path")],
        "create_folder" => &[("name", "path"), ("folder", "path")],
        "append" | "edit" => &[("text", "content"), ("body", "content"), ("heading", "under_heading"), ("section", "under_heading"), ("etag", "expected_etag"), ("replacements", "edits"), ("changes", "edits")],
        "set_frontmatter" => &[("properties", "patch"), ("frontmatter", "patch"), ("values", "patch")],
        _ => &[],
    }
}

const PATH_ALIASES: &[&str] = &["folder", "dir", "directory", "note", "file", "target", "filename", "name"];

fn props(spec: &ToolSpec) -> &Map<String, Value> {
    static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    spec.params["properties"].as_object().unwrap_or(&EMPTY)
}

/// Validates + coerces `args` for `spec`.
pub fn validate(spec: &ToolSpec, args: &Value) -> Result<Map<String, Value>, ToolError> {
    let err = |m: String| ToolError::invalid(m, hint(spec));
    let raw: Map<String, Value> = match args {
        Value::Null => Map::new(),
        Value::Object(m) => m.clone(),
        Value::String(s) if s.trim().is_empty() => Map::new(),
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => return Err(err("arguments must be a JSON object".into())),
        },
        _ => return Err(err("arguments must be a JSON object".into())),
    };
    let props = props(spec);
    let mut out = Map::new();
    for (k, v) in raw {
        let mut key = k.trim().trim_end_matches('?').trim().to_lowercase().replace(['-', ' '], "_");
        if !props.contains_key(&key) {
            if let Some((_, canon)) = aliases(spec.name).iter().find(|(a, _)| *a == key) {
                key = canon.to_string();
            } else if props.contains_key("path") && PATH_ALIASES.contains(&key.as_str()) {
                key = "path".into();
            }
        }
        let Some(schema) = props.get(&key) else {
            let allowed: Vec<&str> = props.keys().map(String::as_str).collect();
            return Err(err(format!(
                "unknown argument `{k}`; allowed: {}",
                if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") }
            )));
        };
        if v.is_null() || out.contains_key(&key) {
            continue;
        }
        let coerced = coerce(&key, schema, v).map_err(err)?;
        if let Some(c) = coerced {
            out.insert(key, c);
        }
    }
    // `path` given as a list for single-path tools, or `path` for `paths` tools: normalise.
    if props.contains_key("paths") && props.contains_key("path")
        && let Some(Value::String(p)) = out.remove("path") {
            let list = out.entry("paths").or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(a) = list {
                a.insert(0, Value::String(p));
            }
        }
    if let Some(req) = spec.params["required"].as_array() {
        for r in req.iter().filter_map(Value::as_str) {
            if !out.contains_key(r) {
                return Err(err(format!("missing required argument `{r}`")));
            }
        }
    }
    if spec.name == "move" || spec.name == "delete" {
        let n = out.get("paths").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
        if n == 0 {
            return Err(err("give `path` or `paths`".into()));
        }
    }
    Ok(out)
}

fn coerce(key: &str, schema: &Value, v: Value) -> Result<Option<Value>, String> {
    if let Some(e) = schema.get("enum").and_then(Value::as_array) {
        let s = match &v {
            Value::String(s) => s.trim().to_lowercase(),
            other => other.to_string(),
        };
        return match e.iter().find(|x| x.as_str().is_some_and(|x| x.eq_ignore_ascii_case(&s))) {
            Some(x) => Ok(Some(x.clone())),
            None => Err(format!(
                "`{key}` must be one of {}",
                e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
            )),
        };
    }
    match schema["type"].as_str() {
        Some("string") => match v {
            Value::String(s) => Ok(Some(Value::String(s))),
            Value::Number(n) => Ok(Some(Value::String(n.to_string()))),
            Value::Bool(b) => Ok(Some(Value::String(b.to_string()))),
            Value::Array(a) if a.len() == 1 && a[0].is_string() => Ok(Some(a[0].clone())),
            _ => Err(format!("`{key}` must be a string")),
        },
        Some("integer") => {
            let n: Option<i64> = match &v {
                Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
                Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| s.trim().parse::<f64>().ok().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
                _ => None,
            };
            let Some(mut n) = n else { return Err(format!("`{key}` must be an integer")) };
            if let Some(min) = schema["minimum"].as_i64() {
                n = n.max(min);
            }
            if let Some(max) = schema["maximum"].as_i64() {
                n = n.min(max);
            }
            Ok(Some(Value::from(n)))
        }
        Some("boolean") => match &v {
            Value::Bool(b) => Ok(Some(Value::Bool(*b))),
            Value::Number(n) if n.as_i64() == Some(0) || n.as_i64() == Some(1) => Ok(Some(Value::Bool(n.as_i64() == Some(1)))),
            Value::String(s) => match s.trim().to_lowercase().as_str() {
                "true" | "yes" | "1" | "да" => Ok(Some(Value::Bool(true))),
                "false" | "no" | "0" | "нет" | "" => Ok(Some(Value::Bool(false))),
                _ => Err(format!("`{key}` must be true or false")),
            },
            _ => Err(format!("`{key}` must be true or false")),
        },
        Some("array") => {
            let items = &schema["items"];
            let arr = match v {
                Value::Array(a) => a,
                Value::String(s) => {
                    let t = s.trim();
                    if t.starts_with('[') {
                        match serde_json::from_str::<Value>(t) {
                            Ok(Value::Array(a)) => a,
                            _ => return Err(format!("`{key}` must be an array")),
                        }
                    } else if key == "tags" {
                        t.split(',').map(|x| Value::String(x.trim().to_string())).filter(|x| x.as_str() != Some("")).collect()
                    } else {
                        vec![Value::String(s)]
                    }
                }
                o @ Value::Object(_) => vec![o],
                _ => return Err(format!("`{key}` must be an array")),
            };
            let mut out = Vec::with_capacity(arr.len());
            let given = arr.len();
            for (i, item) in arr.into_iter().enumerate() {
                match items["type"].as_str() {
                    Some("object") => {
                        let item = match item {
                            Value::String(s) => match serde_json::from_str::<Value>(&s) {
                                Ok(v) => v,
                                // A typographic quote leaked the next keys into the array as text (`"path”: "`):
                                // a fragment, not an item. At least one real item must remain (checked below).
                                Err(_) if s.contains(['”', '“']) => continue,
                                Err(_) => return Err(format!("`{key}[{i}]` must be an object")),
                            },
                            o => o,
                        };
                        let Value::Object(m) = item else { return Err(format!("`{key}[{i}]` must be an object")) };
                        let iprops = items["properties"].as_object().cloned().unwrap_or_default();
                        let mut om = Map::new();
                        for (k, v) in m {
                            let k2 = k.trim().to_lowercase();
                            let k2 = match k2.as_str() {
                                "old_text" | "find" | "search" | "from" | "old_string" => "old".to_string(),
                                "new_text" | "replace" | "to" | "replacement" | "new_string" => "new".to_string(),
                                "line_number" | "line_no" | "lineno" => "line".to_string(),
                                _ => k2,
                            };
                            let Some(ps) = iprops.get(&k2) else {
                                return Err(format!("unknown key `{k}` in `{key}[{i}]`; allowed: {}", iprops.keys().cloned().collect::<Vec<_>>().join(", ")));
                            };
                            if let Some(c) = coerce(&k2, ps, v)? {
                                om.insert(k2, c);
                            }
                        }
                        for r in items["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                            if !om.contains_key(r) {
                                return Err(format!("`{key}[{i}]` needs `{r}`"));
                            }
                        }
                        out.push(Value::Object(om));
                    }
                    _ => {
                        if let Some(c) = coerce(key, items, item)? {
                            out.push(c);
                        }
                    }
                }
            }
            if out.is_empty() && given > 0 && items["type"].as_str() == Some("object") {
                return Err(format!("`{key}` needs at least one object"));
            }
            Ok(Some(Value::Array(out)))
        }
        Some("object") => match v {
            o @ Value::Object(_) => Ok(Some(o)),
            Value::String(s) => match serde_json::from_str::<Value>(&s) {
                Ok(o @ Value::Object(_)) => Ok(Some(o)),
                _ => Err(format!("`{key}` must be an object")),
            },
            _ => Err(format!("`{key}` must be an object")),
        },
        _ => Ok(Some(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::specs::spec;
    use serde_json::json;

    #[test]
    fn coerces_model_quirks() {
        let s = spec("list").unwrap();
        let a = validate(s, &json!({"folder?": "Work", "limit": "3", "recursive": "true", "sort": "Modified"})).unwrap();
        assert_eq!(a["path"], "Work");
        assert_eq!(a["limit"], 3);
        assert_eq!(a["recursive"], true);
        assert_eq!(a["sort"], "modified");
        let a = validate(s, &json!({"limit": 100000})).unwrap();
        assert_eq!(a["limit"], 200, "clamped to maximum");
        let a = validate(s, &Value::String("{\"path\":\"X\"}".into())).unwrap();
        assert_eq!(a["path"], "X");
        // Qwen3's typographic-quote leak: fragments in `edits` are dropped, the real edit stays; fragments alone fail.
        let e = spec("edit").unwrap();
        let a = validate(e, &json!({"path": "A.md", "edits": [{"old": "x", "new": "y"}, "path”: ", "expected_etag”: "]})).unwrap();
        assert_eq!(a["edits"], json!([{"old": "x", "new": "y"}]));
        assert!(validate(e, &json!({"path": "A.md", "edits": ["path”: "]})).is_err());
    }

    #[test]
    fn rejects_unknown_and_missing() {
        let e = validate(spec("read").unwrap(), &json!({"colour": 1})).unwrap_err();
        let ToolError::InvalidArgs { message, schema_hint } = e else { panic!() };
        assert!(message.contains("unknown argument `colour`"), "{message}");
        assert!(schema_hint.starts_with("read(path: string"), "{schema_hint}");
        assert!(validate(spec("read").unwrap(), &json!({})).is_err());
        assert!(validate(spec("list").unwrap(), &json!({"sort": "size"})).is_err());
        assert!(validate(spec("list").unwrap(), &json!([1])).is_err());
        assert!(validate(spec("delete").unwrap(), &json!({})).is_err());
    }

    #[test]
    fn edits_and_paths() {
        let a = validate(
            spec("edit").unwrap(),
            &json!({"path": "a.md", "edits": "[{\"old_text\": \"x\", \"new_text\": \"y\"}]"}),
        )
        .unwrap();
        assert_eq!(a["edits"], json!([{"old": "x", "new": "y"}]));
        let a = validate(spec("delete").unwrap(), &json!({"path": "a.md"})).unwrap();
        assert_eq!(a["paths"], json!(["a.md"]));
        let a = validate(spec("move").unwrap(), &json!({"path": "a.md", "to": "B"})).unwrap();
        assert_eq!(a["paths"], json!(["a.md"]));
        assert_eq!(a["to_folder"], "B");
        let a = validate(spec("rename").unwrap(), &json!({"path": "a.md", "name": "b"})).unwrap();
        assert_eq!(a["new_name"], "b");
        let a = validate(spec("search").unwrap(), &json!({"q": "x", "tags": "a, b"})).unwrap();
        assert_eq!(a["tags"], json!(["a", "b"]));
    }
}
