//! A small, strict subset of JSON Schema: enough to describe a tool's arguments and result, to
//! check them on the way in and out, and to show them to a person in plain words.
//!
//! Supported: `type` (string, number, integer, boolean, object, array, null, or a list of those),
//! `properties`, `required`, `additionalProperties` (bool or schema), `enum`, `const`, `minimum`,
//! `maximum`, `minLength`, `maxLength`, `items`, `minItems`, `maxItems`, `anyOf`, `oneOf`, `allOf`
//! and the annotations `description`, `title`, `default`, `examples`, `format`. Anything else is
//! ignored (never trusted to mean something). A schema is bounded in size and depth, and both
//! checking and describing are bounded too, so a hostile schema cannot cost much.

use serde_json::{Map, Value, json};

const MAX_DEPTH: usize = 8;
const MAX_SCHEMA_BYTES: usize = 16 * 1024;
const MAX_ERRORS: usize = 8;

const TYPES: &[&str] = &["string", "number", "integer", "boolean", "object", "array", "null"];

/// Problems with a schema itself (as opposed to a value that does not fit it). The root of a tool
/// schema must be an object schema.
pub fn check_schema(schema: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if !schema.is_object() {
        return vec!["The schema must be a JSON object.".into()];
    }
    if schema.to_string().len() > MAX_SCHEMA_BYTES {
        return vec![format!("The schema is larger than {} KB.", MAX_SCHEMA_BYTES / 1024)];
    }
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        problems.push("The root of the schema must have \"type\": \"object\".".into());
    }
    walk_schema(schema, "schema", 0, &mut problems);
    problems.truncate(MAX_ERRORS);
    problems
}

fn walk_schema(s: &Value, path: &str, depth: usize, problems: &mut Vec<String>) {
    if depth > MAX_DEPTH {
        problems.push(format!("{path}: nested more than {MAX_DEPTH} levels deep."));
        return;
    }
    let Some(o) = s.as_object() else {
        problems.push(format!("{path}: a schema must be an object."));
        return;
    };
    match o.get("type") {
        None => {}
        Some(Value::String(t)) => {
            if !TYPES.contains(&t.as_str()) {
                problems.push(format!("{path}: unknown type `{t}`."));
            }
        }
        Some(Value::Array(list)) => {
            for t in list {
                if !t.as_str().is_some_and(|t| TYPES.contains(&t)) {
                    problems.push(format!("{path}: unknown type in the type list."));
                }
            }
        }
        Some(_) => problems.push(format!("{path}: `type` must be a string or a list.")),
    }
    if let Some(props) = o.get("properties") {
        match props.as_object() {
            Some(p) => {
                for (k, v) in p {
                    walk_schema(v, &format!("{path}.{k}"), depth + 1, problems);
                }
            }
            None => problems.push(format!("{path}: `properties` must be an object.")),
        }
    }
    if let Some(req) = o.get("required") {
        let ok = req.as_array().is_some_and(|a| a.iter().all(Value::is_string));
        if !ok {
            problems.push(format!("{path}: `required` must be a list of property names."));
        }
    }
    if let Some(items) = o.get("items") {
        walk_schema(items, &format!("{path}[]"), depth + 1, problems);
    }
    if let Some(ap) = o.get("additionalProperties") {
        if ap.is_object() {
            walk_schema(ap, &format!("{path}.*"), depth + 1, problems);
        } else if !ap.is_boolean() {
            problems.push(format!("{path}: `additionalProperties` must be true, false or a schema."));
        }
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(list) = o.get(key) {
            match list.as_array() {
                Some(a) => {
                    for (i, v) in a.iter().enumerate() {
                        walk_schema(v, &format!("{path}.{key}[{i}]"), depth + 1, problems);
                    }
                }
                None => problems.push(format!("{path}: `{key}` must be a list of schemas.")),
            }
        }
    }
    if let Some(e) = o.get("enum") {
        if !e.is_array() {
            problems.push(format!("{path}: `enum` must be a list."));
        }
    }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn type_matches(want: &str, v: &Value) -> bool {
    match want {
        "number" => v.is_number(),
        "integer" => v.as_i64().is_some() || v.as_u64().is_some() || v.as_f64().is_some_and(|f| f.fract() == 0.0 && f.is_finite()),
        other => type_name(v) == other,
    }
}

/// Everything wrong with `value` against `schema`, phrased for the model (it is sent back as a
/// tool error) and for a person. Empty means it fits.
pub fn validate(schema: &Value, value: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    check(schema, value, "", 0, &mut errors);
    errors.truncate(MAX_ERRORS);
    errors
}

fn at(path: &str) -> String {
    if path.is_empty() { "the value".into() } else { format!("`{}`", path.trim_start_matches('.')) }
}

fn check(schema: &Value, v: &Value, path: &str, depth: usize, errors: &mut Vec<String>) {
    if errors.len() >= MAX_ERRORS || depth > MAX_DEPTH + 4 {
        return;
    }
    let Some(s) = schema.as_object() else { return };
    if let Some(t) = s.get("type") {
        let allowed: Vec<&str> = match t {
            Value::String(t) => vec![t.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !allowed.is_empty() && !allowed.iter().any(|t| type_matches(t, v)) {
            errors.push(format!("{} should be {}, not {}.", at(path), allowed.join(" or "), type_name(v)));
            return;
        }
    }
    if let Some(Value::Array(options)) = s.get("enum") {
        if !options.contains(v) {
            let list: Vec<String> = options.iter().take(8).map(|o| o.to_string()).collect();
            errors.push(format!("{} must be one of {}.", at(path), list.join(", ")));
        }
    }
    if let Some(c) = s.get("const") {
        if c != v {
            errors.push(format!("{} must be {}.", at(path), c));
        }
    }
    if let Some(n) = v.as_f64() {
        if let Some(min) = s.get("minimum").and_then(Value::as_f64) {
            if n < min {
                errors.push(format!("{} must be at least {min}.", at(path)));
            }
        }
        if let Some(max) = s.get("maximum").and_then(Value::as_f64) {
            if n > max {
                errors.push(format!("{} must be at most {max}.", at(path)));
            }
        }
    }
    if let Some(text) = v.as_str() {
        let len = text.chars().count() as u64;
        if let Some(min) = s.get("minLength").and_then(Value::as_u64) {
            if len < min {
                errors.push(format!("{} must be at least {min} characters.", at(path)));
            }
        }
        if let Some(max) = s.get("maxLength").and_then(Value::as_u64) {
            if len > max {
                errors.push(format!("{} must be at most {max} characters.", at(path)));
            }
        }
    }
    if let Some(items) = v.as_array() {
        let len = items.len() as u64;
        if let Some(min) = s.get("minItems").and_then(Value::as_u64) {
            if len < min {
                errors.push(format!("{} needs at least {min} items.", at(path)));
            }
        }
        if let Some(max) = s.get("maxItems").and_then(Value::as_u64) {
            if len > max {
                errors.push(format!("{} may have at most {max} items.", at(path)));
            }
        }
        if let Some(item_schema) = s.get("items") {
            for (i, item) in items.iter().enumerate().take(200) {
                check(item_schema, item, &format!("{path}[{i}]"), depth + 1, errors);
            }
        }
    }
    if let Some(obj) = v.as_object() {
        if let Some(Value::Array(req)) = s.get("required") {
            for r in req.iter().filter_map(Value::as_str) {
                if !obj.contains_key(r) {
                    errors.push(format!("{} is missing the required field `{r}`.", at(path)));
                }
            }
        }
        let props = s.get("properties").and_then(Value::as_object);
        for (k, val) in obj {
            let child = format!("{path}.{k}");
            match props.and_then(|p| p.get(k)) {
                Some(prop_schema) => check(prop_schema, val, &child, depth + 1, errors),
                None => match s.get("additionalProperties") {
                    Some(Value::Bool(false)) => errors.push(format!("{} has an unexpected field `{k}`.", at(path))),
                    Some(extra @ Value::Object(_)) => check(extra, val, &child, depth + 1, errors),
                    _ => {}
                },
            }
        }
    }
    for key in ["allOf"] {
        if let Some(Value::Array(list)) = s.get(key) {
            for sub in list {
                check(sub, v, path, depth + 1, errors);
            }
        }
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(Value::Array(list)) = s.get(key) {
            let matches = list.iter().filter(|sub| validate_quiet(sub, v)).count();
            let ok = if key == "oneOf" { matches == 1 } else { matches >= 1 };
            if !ok {
                errors.push(format!("{} does not match {}.", at(path), if key == "oneOf" { "exactly one of the allowed shapes" } else { "any of the allowed shapes" }));
            }
        }
    }
}

fn validate_quiet(schema: &Value, v: &Value) -> bool {
    let mut e = Vec::new();
    check(schema, v, "", 0, &mut e);
    e.is_empty()
}

/// Does `actual` contain everything `expected` says? Objects: every expected key must match
/// (extra keys are fine). Arrays: same length, element-wise. Numbers compare with a tiny tolerance
/// so `0.1 + 0.2` style differences do not fail an example. Returns what differs, for the generator.
pub fn partial_match(expected: &Value, actual: &Value) -> Vec<String> {
    let mut diffs = Vec::new();
    walk_match(expected, actual, "result", &mut diffs);
    diffs.truncate(MAX_ERRORS);
    diffs
}

fn walk_match(expected: &Value, actual: &Value, path: &str, diffs: &mut Vec<String>) {
    if diffs.len() >= MAX_ERRORS {
        return;
    }
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                match a.get(k) {
                    Some(av) => walk_match(ev, av, &format!("{path}.{k}"), diffs),
                    None => diffs.push(format!("{path}.{k} is missing (expected {ev})")),
                }
            }
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                diffs.push(format!("{path} has {} items, expected {}", a.len(), e.len()));
            } else {
                for (i, (ev, av)) in e.iter().zip(a).enumerate() {
                    walk_match(ev, av, &format!("{path}[{i}]"), diffs);
                }
            }
        }
        (Value::Number(e), Value::Number(a)) => {
            let (e, a) = (e.as_f64().unwrap_or(f64::NAN), a.as_f64().unwrap_or(f64::NAN));
            if (e - a).abs() > 1e-9_f64.max(e.abs() * 1e-9) {
                diffs.push(format!("{path} is {a}, expected {e}"));
            }
        }
        (e, a) => {
            if e != a {
                diffs.push(format!("{path} is {a}, expected {e}"));
            }
        }
    }
}

// ---- for models and for people ---------------------------------------------------------------------

/// The `parameters` object a tool is offered to the model with: the tool's input schema plus an
/// optional `why`, minus `additionalProperties: false` (which would reject `why`). `why` is removed
/// again before the arguments are validated or sent to the tool.
pub fn model_parameters(input_schema: &Value) -> Value {
    let mut p = match input_schema {
        Value::Object(o) => Value::Object(o.clone()),
        _ => json!({ "type": "object" }),
    };
    if let Some(o) = p.as_object_mut() {
        o.insert("type".into(), json!("object"));
        o.remove("additionalProperties");
        let props = o.entry("properties").or_insert_with(|| json!({}));
        if let Some(props) = props.as_object_mut() {
            props.entry("why").or_insert_with(|| {
                json!({ "type": "string", "description": "One short sentence: why you are using this tool now. Shown in the person's tool history." })
            });
        }
    }
    p
}

/// A flat, plain-words description of an object schema's fields: `[{name, type, required, description}]`.
pub fn describe_fields(schema: &Value) -> Vec<Value> {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else { return Vec::new() };
    props
        .iter()
        .take(40)
        .map(|(name, p)| {
            let ty = match p.get("type") {
                Some(Value::String(t)) => t.clone(),
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" or "),
                _ => "any".into(),
            };
            let mut field = Map::new();
            field.insert("name".into(), json!(name));
            field.insert("type".into(), json!(ty));
            field.insert("required".into(), json!(required.contains(&name.as_str())));
            field.insert("description".into(), json!(p.get("description").and_then(Value::as_str).unwrap_or("")));
            if let Some(e) = p.get("enum") {
                field.insert("options".into(), e.clone());
            }
            Value::Object(field)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "host": { "type": "string", "minLength": 1 },
                "threshold": { "type": "number", "minimum": 0, "maximum": 100 },
                "mode": { "enum": ["cpu", "memory"] },
                "tags": { "type": "array", "items": { "type": "string" }, "maxItems": 2 }
            },
            "required": ["host"],
            "additionalProperties": false
        })
    }

    #[test]
    fn good_values_pass() {
        assert!(validate(&schema(), &json!({ "host": "a", "threshold": 85.5, "mode": "cpu", "tags": ["x"] })).is_empty());
    }

    #[test]
    fn bad_values_say_what_is_wrong() {
        let e = validate(&schema(), &json!({ "threshold": 101, "mode": "disk", "tags": [1, "b", "c"], "extra": true }));
        let all = e.join("\n");
        assert!(all.contains("missing the required field `host`"), "{all}");
        assert!(all.contains("at most 100"), "{all}");
        assert!(all.contains("one of"), "{all}");
        assert!(all.contains("unexpected field `extra`"), "{all}");
        assert!(all.contains("at most 2 items"), "{all}");
        assert!(validate(&schema(), &json!("nope")).join("").contains("should be object"));
    }

    #[test]
    fn integers_and_numbers() {
        let s = json!({ "type": "object", "properties": { "n": { "type": "integer" } } });
        assert!(validate(&s, &json!({ "n": 3 })).is_empty());
        assert!(validate(&s, &json!({ "n": 3.0 })).is_empty());
        assert!(!validate(&s, &json!({ "n": 3.5 })).is_empty());
    }

    #[test]
    fn schemas_are_checked() {
        assert!(check_schema(&schema()).is_empty());
        assert!(!check_schema(&json!({ "type": "string" })).is_empty());
        assert!(!check_schema(&json!({ "type": "object", "properties": { "a": { "type": "datetime" } } })).is_empty());
        assert!(!check_schema(&json!({ "type": "object", "required": "host" })).is_empty());
        assert!(!check_schema(&json!([1])).is_empty());
        let mut deep = json!({ "type": "string" });
        for _ in 0..12 {
            deep = json!({ "type": "object", "properties": { "a": deep } });
        }
        assert!(!check_schema(&deep).is_empty());
    }

    #[test]
    fn any_of_and_one_of() {
        let s = json!({ "type": "object", "properties": { "v": { "anyOf": [{ "type": "string" }, { "type": "integer" }] } } });
        assert!(validate(&s, &json!({ "v": "a" })).is_empty());
        assert!(validate(&s, &json!({ "v": 2 })).is_empty());
        assert!(!validate(&s, &json!({ "v": true })).is_empty());
    }

    #[test]
    fn partial_matching_is_lenient_about_extras_and_strict_about_values() {
        let actual = json!({ "cpu": 91.0, "high": true, "samples": [1, 2], "note": "x" });
        assert!(partial_match(&json!({ "cpu": 91, "high": true }), &actual).is_empty());
        assert!(!partial_match(&json!({ "cpu": 90 }), &actual).is_empty());
        assert!(!partial_match(&json!({ "samples": [1] }), &actual).is_empty());
        assert!(!partial_match(&json!({ "missing": 1 }), &actual).is_empty());
        assert!(partial_match(&json!({ "x": 0.30000000000000004 }), &json!({ "x": 0.3 })).is_empty());
    }

    #[test]
    fn model_parameters_gain_why_and_lose_additional_properties() {
        let p = model_parameters(&schema());
        assert!(p["properties"]["why"].is_object());
        assert!(p.get("additionalProperties").is_none());
        assert!(p["required"].as_array().unwrap().iter().any(|r| r == "host"));
        let fields = describe_fields(&schema());
        assert_eq!(fields.iter().find(|f| f["name"] == "host").unwrap()["required"], true);
    }
}
