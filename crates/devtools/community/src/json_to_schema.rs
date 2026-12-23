//! `json-to-schema`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

// it-tools PR #1166.

/// Stricter than `v.parse::<jiff::Timestamp>()`, which also takes the short ISO 8601
/// spellings that a schema validator would then refuse as a `date-time`.
fn is_rfc3339(v: &str) -> bool {
    // Two-digit months and days, and no sign on the year.
    if v.as_bytes().get(4) != Some(&b'-') || v.as_bytes().get(7) != Some(&b'-') {
        return false;
    }
    let v = v.to_ascii_uppercase().replacen(' ', "T", 1);
    let v = match v.strip_suffix('Z') {
        Some(v) => format!("{v}+00:00"),
        None => v,
    };
    jiff::fmt::strtime::parse("%Y-%m-%dT%H:%M:%S%.f%:z", &v).is_ok_and(|t| t.to_datetime().is_ok())
}

pub(crate) fn string_format(v: &str) -> Option<&'static str> {
    if v.len() == 36 && uuid::Uuid::parse_str(v).is_ok() {
        return Some("uuid");
    }
    if is_rfc3339(v) {
        return Some("date-time");
    }
    if jiff::civil::Date::strptime("%Y-%m-%d", v).is_ok() {
        return Some("date");
    }
    if v.starts_with("http://") || v.starts_with("https://") {
        return Some("uri");
    }
    // Deliberately crude: a schema hint, not an address validator.
    let (user, host) = v.split_once('@')?;
    (!user.is_empty() && host.contains('.') && !host.contains(' ')).then_some("email")
}

/// One schema that every one of `values` satisfies.
///
/// A list is described by all of its elements and not by the first: with
/// `[{"a": 1}, {"a": 1.5, "b": 2}]`, the first alone gives a schema that rejects
/// the very document it was made from.
fn infer_all(values: &[&Value]) -> Value {
    let kind = |v: &Value| match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    let mut kinds: Vec<&str> = Vec::new();
    for v in values {
        let k = kind(v);
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    // Every integer is a number.
    if kinds.contains(&"number") {
        kinds.retain(|k| *k != "integer");
    }
    let schemas: Vec<Value> = kinds
        .iter()
        .map(|k| {
            let own: Vec<&Value> = values.iter().copied().filter(|v| kind(v) == *k).collect();
            match *k {
                "string" => {
                    let mut formats = own.iter().map(|v| v.as_str().and_then(string_format));
                    let first = formats.next().flatten();
                    match first.filter(|f| formats.all(|other| other == Some(*f))) {
                        Some(f) => json!({ "type": "string", "format": f }),
                        None => json!({ "type": "string" }),
                    }
                }
                "array" => {
                    let items: Vec<&Value> =
                        own.iter().filter_map(|v| v.as_array()).flatten().collect();
                    json!({
                        "type": "array",
                        "items": if items.is_empty() { json!({}) } else { infer_all(&items) },
                    })
                }
                "object" => {
                    let maps: Vec<_> = own.iter().filter_map(|v| v.as_object()).collect();
                    let mut keys: Vec<&String> = Vec::new();
                    let mut seen = std::collections::HashSet::new();
                    for key in maps.iter().flat_map(|m| m.keys()) {
                        if seen.insert(key) {
                            keys.push(key);
                        }
                    }
                    let properties = keys
                        .iter()
                        .map(|k| {
                            let of: Vec<&Value> = maps.iter().filter_map(|m| m.get(*k)).collect();
                            ((*k).clone(), infer_all(&of))
                        })
                        .collect();
                    let required: Vec<&&String> = keys
                        .iter()
                        .filter(|k| maps.iter().all(|m| m.contains_key(**k)))
                        .collect();
                    json!({
                        "type": "object",
                        "properties": Value::Object(properties),
                        "required": required,
                    })
                }
                plain => json!({ "type": plain }),
            }
        })
        .collect();
    match schemas.len() {
        1 => schemas.into_iter().next().unwrap_or_default(),
        // Bare type names fit in one list; anything with more to say does not.
        _ if schemas
            .iter()
            .all(|s| s.as_object().is_some_and(|o| o.len() == 1)) =>
        {
            json!({ "type": kinds })
        }
        _ => json!({ "anyOf": schemas }),
    }
}

pub(crate) fn infer_schema(v: &Value) -> Value {
    infer_all(&[v])
}

pub(crate) fn json_to_schema(a: &Args) -> Result<String> {
    let raw = s(a, "input", "").trim();
    if raw.is_empty() {
        bail!("no JSON input");
    }
    let value: Value = serde_json::from_str(raw).context("invalid JSON")?;
    let mut schema = infer_schema(&value);
    if let Some(obj) = schema.as_object_mut() {
        obj.insert(
            "$schema".into(),
            json!("http://json-schema.org/draft-07/schema#"),
        );
    }
    Ok(serde_json::to_string_pretty(&schema)?)
}

pub static TOOL: Tool = Tool {
    id: "json-to-schema",
    name: "JSON to JSON Schema",
    description: "Infer a draft-07 JSON Schema from a sample document.",
    category: Category::Data,
    keywords: &["json", "schema", "draft", "infer", "validate", "types"],
    fields: &[Field::area("input", "Sample JSON")],
    kind: Kind::Pure,
    run: json_to_schema,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_described_by_all_of_its_elements() {
        let v: Value =
            serde_json::from_str(r#"[{"a":1,"c":null},{"a":1.5,"b":"x","c":"y"}]"#).unwrap();
        assert_eq!(
            infer_schema(&v),
            json!({"type": "array", "items": {
                "type": "object",
                "properties": {
                    "a": {"type": "number"},
                    "c": {"type": ["null", "string"]},
                    "b": {"type": "string"},
                },
                "required": ["a", "c"],
            }})
        );
        let v: Value = serde_json::from_str(r#"[1, [2], []]"#).unwrap();
        assert_eq!(
            infer_schema(&v)["items"],
            json!({"anyOf": [
                {"type": "integer"},
                {"type": "array", "items": {"type": "integer"}},
            ]})
        );
    }

    #[test]
    fn a_format_holds_only_when_every_string_has_it() {
        let v = json!(["2024-01-01", "soon"]);
        assert_eq!(infer_schema(&v)["items"], json!({"type": "string"}));
    }
}
