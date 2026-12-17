//! The Chalk Canvas document format, protocol version 1.
//!
//! A document is JSON: `{"canvas": 1, "title": "…", "root": <node>}`. A node is
//! `{"type": "<component>", …props…}`. The component set is closed — [`NODE_TYPES`] — and every
//! client renders it with native components. Nothing in a document can run: there are no
//! expressions beyond reading values, no URLs that are fetched, and no markup.
//!
//! ## Data binding
//!
//! Any string may contain `{{ path | pipe }}`. Paths read the application's **view model**
//! (`model.total`), the loop variable of an enclosing `for`/`list` (`item.name`, `loop.index`)
//! or `app.name`. A string that is exactly one binding keeps its JSON type (so `"rows":
//! "{{model.history}}"` is an array). Pipes format the value: `money`, `number:2`, `percent`
//! (0.125 → 12.5%), `pct` (12.5 → 12.5%), `round:n`, `upper`, `lower`, `title`, `date`, `count`,
//! `join:, `, `default:text`, `not`, `eq:value`.
//!
//! ## Resolution
//!
//! [`resolve`] runs on the server. It expands `for`/`if`, substitutes bindings, formats table
//! cells, sanitises chart data and URLs, and returns a tree of *concrete* values. Clients never
//! evaluate bindings; they draw the tree and send events back
//! (`POST /api/apps/{id}/event {action, payload, inputs}`).
//!
//! ## Components
//!
//! Layout: `column`, `row`, `grid`, `card`, `section`, `tabs`, `divider`, `spacer`.
//! Content: `text`, `stat`, `progress`, `badge`, `link`, `list`, `table`, `chart`.
//! Input: `input`, `select`, `toggle`, `slider`, `button`, `file`, `form`.
//! Structure (removed during resolution): `for`, `if`.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

/// The protocol version a document declares and clients implement.
pub const VERSION: u64 = 1;

pub const NODE_TYPES: &[&str] = &[
    "column", "row", "grid", "card", "section", "tabs", "divider", "spacer", "text", "stat",
    "progress", "badge", "link", "list", "table", "chart", "input", "select", "toggle", "slider",
    "button", "file", "form", "for", "if",
];

const MAX_DEPTH: usize = 12;
const MAX_NODES: usize = 1500;
const MAX_LOOP: usize = 200;
const MAX_ROWS: usize = 500;
const MAX_POINTS: usize = 2000;
const MAX_STR: usize = 4000;
const MAX_DOC_BYTES: usize = 128 * 1024;
const MAX_PAYLOAD_BYTES: usize = 8 * 1024;

const ACCENTS: &[&str] = &["mint", "coral", "lilac", "sun"];
const TONES: &[&str] = &["normal", "good", "warn", "bad", "muted"];
const TEXT_STYLES: &[&str] = &["title", "heading", "subheading", "body", "caption", "code", "muted"];
const CHART_KINDS: &[&str] = &["line", "bar", "pie", "area"];
const INPUT_KINDS: &[&str] = &["text", "number", "date", "time", "email", "search"];
const FORMATS: &[&str] = &["text", "number", "money", "percent", "date"];

/// An action name an application can receive: short, no spaces.
pub fn valid_action(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn edit_distance(a: &str, b: &str) -> usize {
    // Optimal string alignment: insert, delete, substitute and swap two neighbours.
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

fn suggest(word: &str, options: &[&str]) -> String {
    options
        .iter()
        .map(|o| (edit_distance(word, o), *o))
        .filter(|(d, _)| *d <= 2)
        .min_by_key(|(d, _)| *d)
        .map(|(_, o)| format!(" (did you mean \"{o}\"?)"))
        .unwrap_or_default()
}

// ---- static validation -----------------------------------------------------------------------

/// Checks a document as written, without any data. Returns human-readable problems (empty when
/// the document is valid). Unknown *properties* are tolerated; unknown *components*, broken
/// structure, bad action names and oversized documents are not.
pub fn validate(doc: &Value) -> Vec<String> {
    let mut v = Validator::default();
    if doc.to_string().len() > MAX_DOC_BYTES {
        v.problems.push(format!("The document is larger than {} KB.", MAX_DOC_BYTES / 1024));
        return v.problems;
    }
    if doc.get("canvas").and_then(Value::as_u64) != Some(VERSION) {
        v.problems.push("`canvas` must be 1.".into());
    }
    match doc.get("root") {
        Some(root) if root.is_object() => v.walk(root, "root", 0),
        _ => v.problems.push("The document needs a `root` node.".into()),
    }
    v.problems.truncate(20);
    v.problems
}

#[derive(Default)]
struct Validator {
    problems: Vec<String>,
    names: HashSet<String>,
    count: usize,
}

impl Validator {
    fn problem(&mut self, path: &str, msg: impl AsRef<str>) {
        self.problems.push(format!("{path}: {}", msg.as_ref()));
    }

    fn action(&mut self, path: &str, v: Option<&Value>, required: bool) {
        match v.and_then(Value::as_str) {
            Some(a) if valid_action(a) => {}
            Some(a) => self.problem(path, format!("action \"{a}\" must be 1–48 letters, digits, _ - . or :")),
            None if required => self.problem(path, "needs an `action`"),
            None => {}
        }
    }

    fn name(&mut self, path: &str, n: &Map<String, Value>) {
        match n.get("name").and_then(Value::as_str) {
            Some(name) if valid_name(name) => {
                if !self.names.insert(name.to_string()) {
                    self.problem(path, format!("input name \"{name}\" is used twice; names must be unique"));
                }
            }
            _ => self.problem(path, "needs a `name` of letters, digits, _ or -"),
        }
    }

    fn children(&mut self, v: Option<&Value>, path: &str, depth: usize) {
        match v {
            None => {}
            Some(Value::Array(items)) => {
                for (i, c) in items.iter().enumerate() {
                    self.walk(c, &format!("{path}[{i}]"), depth + 1);
                }
            }
            Some(_) => self.problem(path, "`children` must be an array"),
        }
    }

    fn walk(&mut self, node: &Value, path: &str, depth: usize) {
        if depth > MAX_DEPTH {
            self.problem(path, format!("nested deeper than {MAX_DEPTH} levels"));
            return;
        }
        self.count += 1;
        if self.count > MAX_NODES + 200 {
            if self.count == MAX_NODES + 201 {
                self.problem(path, "the document has too many components");
            }
            return;
        }
        let Some(n) = node.as_object() else {
            self.problem(path, "a node must be an object");
            return;
        };
        let Some(ty) = n.get("type").and_then(Value::as_str) else {
            self.problem(path, "a node needs a string `type`");
            return;
        };
        if !NODE_TYPES.contains(&ty) {
            self.problem(path, format!("unknown component \"{ty}\"{}", suggest(ty, NODE_TYPES)));
            return;
        }
        match ty {
            "column" | "row" | "grid" | "card" | "section" => {
                self.children(n.get("children"), &format!("{path}.children"), depth);
            }
            "form" => {
                self.children(n.get("children"), &format!("{path}.children"), depth);
                match n.get("submit") {
                    Some(Value::Object(s)) => {
                        self.action(&format!("{path}.submit"), s.get("action"), true);
                        if s.get("label").and_then(Value::as_str).is_none() {
                            self.problem(&format!("{path}.submit"), "needs a `label`");
                        }
                    }
                    _ => self.problem(path, "a form needs a `submit` object {label, action}"),
                }
            }
            "tabs" => match n.get("tabs") {
                Some(Value::Array(tabs)) if !tabs.is_empty() => {
                    for (i, t) in tabs.iter().enumerate() {
                        let p = format!("{path}.tabs[{i}]");
                        if t.get("label").and_then(Value::as_str).is_none() {
                            self.problem(&p, "a tab needs a `label`");
                        }
                        self.children(t.get("children"), &format!("{p}.children"), depth);
                    }
                }
                _ => self.problem(path, "`tabs` needs a non-empty `tabs` array of {label, children}"),
            },
            "for" => {
                if n.get("each").and_then(Value::as_str).is_none() {
                    self.problem(path, "`for` needs `each` (a path such as \"model.items\")");
                }
                match n.get("template") {
                    Some(t) => self.walk(t, &format!("{path}.template"), depth + 1),
                    None => self.problem(path, "`for` needs a `template` node"),
                }
            }
            "if" => {
                if n.get("when").and_then(Value::as_str).is_none() {
                    self.problem(path, "`if` needs `when` (a path such as \"model.error\")");
                }
                self.children(n.get("then"), &format!("{path}.then"), depth);
                self.children(n.get("else"), &format!("{path}.else"), depth);
            }
            "button" => {
                self.action(path, n.get("action"), true);
                if n.get("label").and_then(Value::as_str).is_none() {
                    self.problem(path, "a button needs a `label`");
                }
            }
            "file" => {
                self.action(path, n.get("action"), true);
                if n.get("label").and_then(Value::as_str).is_none() {
                    self.problem(path, "a file picker needs a `label`");
                }
            }
            "input" | "select" | "toggle" | "slider" => {
                self.name(path, n);
                self.action(path, n.get("action"), false);
                if ty == "select" && n.get("options").is_none() {
                    self.problem(path, "a select needs `options`");
                }
            }
            "list" => {
                if n.get("each").is_none() && n.get("items").is_none() {
                    self.problem(path, "a list needs `each` (with an `item` template) or static `items`");
                }
                if let Some(item) = n.get("item") {
                    self.action(&format!("{path}.item"), item.get("action"), false);
                }
            }
            "table" => match n.get("columns") {
                Some(Value::Array(cols)) if !cols.is_empty() => {
                    for (i, c) in cols.iter().enumerate() {
                        if c.get("key").is_none() || c.get("label").and_then(Value::as_str).is_none() {
                            self.problem(&format!("{path}.columns[{i}]"), "a column needs `key` and `label`");
                        }
                    }
                }
                _ => self.problem(path, "a table needs a non-empty `columns` array"),
            },
            "chart" => {
                let kind = n.get("kind").and_then(Value::as_str).unwrap_or("bar");
                if !CHART_KINDS.contains(&kind) {
                    self.problem(path, format!("chart kind \"{kind}\" must be one of {}", CHART_KINDS.join(", ")));
                }
                if n.get("data").is_none() {
                    self.problem(path, "a chart needs `data` (e.g. \"{{model.spending}}\")");
                }
            }
            "link" => {
                if n.get("url").is_none() {
                    self.problem(path, "a link needs a `url`");
                }
            }
            _ => {}
        }
    }
}

// ---- resolution ------------------------------------------------------------------------------

/// Facts about the application available to bindings as `app.*`.
pub struct AppInfo<'a> {
    pub name: &'a str,
}

/// Binds `model` into `doc` and returns the tree clients render:
/// `{"canvas": 1, "title": "…", "root": <resolved node>}`.
pub fn resolve(doc: &Value, model: &Value, app: &AppInfo) -> Result<Value, String> {
    let problems = validate(doc);
    if let Some(first) = problems.first() {
        return Err(first.clone());
    }
    let app_value = json!({ "name": app.name });
    let mut r = Resolver {
        model,
        app: &app_value,
        vars: Vec::new(),
        nodes: 0,
        fatal: None,
    };
    let mut out = Vec::new();
    r.node(&doc["root"], "root", 0, &mut out);
    if let Some(f) = r.fatal {
        return Err(f);
    }
    let root = out
        .into_iter()
        .next()
        .unwrap_or_else(|| json!({ "type": "column", "gap": 12, "children": [] }));
    let title = doc
        .get("title")
        .and_then(Value::as_str)
        .map(|t| t.chars().take(80).collect::<String>())
        .unwrap_or_else(|| app.name.to_string());
    Ok(json!({ "canvas": VERSION, "title": title, "root": root }))
}

struct Resolver<'a> {
    model: &'a Value,
    app: &'a Value,
    vars: Vec<(String, Value)>,
    nodes: usize,
    fatal: Option<String>,
}

fn clip(s: &str) -> String {
    if s.chars().count() > MAX_STR {
        s.chars().take(MAX_STR).collect()
    } else {
        s.to_string()
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty() && !matches!(s.as_str(), "false" | "0" | "null"),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace(',', "").parse::<f64>().ok(),
        Value::Bool(_) | Value::Null => None,
        _ => None,
    }
}

/// A number as short text: integers without a decimal point, otherwise up to six decimals.
fn plain_number(n: f64) -> String {
    if !n.is_finite() {
        return String::new();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    let s = format!("{n:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => plain_number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join(", "),
        Value::Object(_) => String::new(),
    }
}

fn group_thousands(int: &str) -> String {
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fixed(n: f64, decimals: usize) -> String {
    let neg = n < 0.0 && (n.abs() * 10f64.powi(decimals as i32)).round() > 0.0;
    let text = format!("{:.*}", decimals, n.abs());
    let (int, frac) = match text.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.to_string())),
        None => (text, None),
    };
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&group_thousands(&int));
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    out
}

fn format_value(v: &Value, format: &str) -> String {
    match format {
        "money" => num(v).map(|n| {
            let body = fixed(n.abs(), 2);
            if n < -0.004 { format!("-${body}") } else { format!("${body}") }
        }).unwrap_or_else(|| text_of(v)),
        "number" => num(v).map(|n| if n.fract() == 0.0 { fixed(n, 0) } else { fixed(n, 2) }).unwrap_or_else(|| text_of(v)),
        "percent" => num(v).map(|n| format!("{}%", plain_number((n * 1000.0).round() / 10.0))).unwrap_or_else(|| text_of(v)),
        "date" => {
            let s = text_of(v);
            chrono::NaiveDate::parse_from_str(s.get(..10).unwrap_or(&s), "%Y-%m-%d")
                .map(|d| d.format("%b %-d, %Y").to_string())
                .unwrap_or(s)
        }
        _ => text_of(v),
    }
}

fn apply_pipe(name: &str, arg: &str, v: Value) -> Value {
    match name {
        "money" => Value::String(format_value(&v, "money").replacen('$', if arg.is_empty() { "$" } else { arg }, 1)),
        "number" => match (num(&v), arg.parse::<usize>().ok()) {
            (Some(n), Some(d)) => Value::String(fixed(n, d.min(8))),
            (Some(_), None) => Value::String(format_value(&v, "number")),
            _ => v,
        },
        "percent" => Value::String(format_value(&v, "percent")),
        "pct" => match num(&v) {
            Some(n) => Value::String(format!("{}%", plain_number((n * 10.0).round() / 10.0))),
            None => v,
        },
        "round" => match num(&v) {
            Some(n) => {
                let d = arg.parse::<i32>().unwrap_or(0).clamp(0, 8);
                let f = 10f64.powi(d);
                json!((n * f).round() / f)
            }
            None => v,
        },
        "upper" => Value::String(text_of(&v).to_uppercase()),
        "lower" => Value::String(text_of(&v).to_lowercase()),
        "title" => Value::String(
            text_of(&v)
                .split_whitespace()
                .map(|w| {
                    let mut c = w.chars();
                    match c.next() {
                        Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        "date" => Value::String(format_value(&v, "date")),
        "count" => json!(match &v {
            Value::Array(a) => a.len(),
            Value::Object(o) => o.len(),
            Value::String(s) => s.chars().count(),
            _ => 0,
        }),
        "join" => Value::String(match &v {
            Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join(if arg.is_empty() { ", " } else { arg }),
            other => text_of(other),
        }),
        "default" => {
            if truthy(&v) || matches!(v, Value::Number(_)) { v } else { Value::String(arg.to_string()) }
        }
        "not" => Value::Bool(!truthy(&v)),
        "eq" => Value::Bool(text_of(&v) == arg),
        "gt" => Value::Bool(num(&v).zip(arg.parse::<f64>().ok()).is_some_and(|(a, b)| a > b)),
        "lt" => Value::Bool(num(&v).zip(arg.parse::<f64>().ok()).is_some_and(|(a, b)| a < b)),
        _ => v,
    }
}

impl Resolver<'_> {
    fn fail(&mut self, msg: String) {
        if self.fatal.is_none() {
            self.fatal = Some(msg);
        }
    }

    fn lookup(&self, path: &str) -> Value {
        let mut parts = path.trim().split('.').filter(|p| !p.is_empty());
        let Some(root) = parts.next() else {
            return Value::Null;
        };
        let mut cur: &Value = match root {
            "model" => self.model,
            "app" => self.app,
            name => match self.vars.iter().rev().find(|(n, _)| n == name) {
                Some((_, v)) => v,
                None => return Value::Null,
            },
        };
        for part in parts {
            cur = match cur {
                Value::Array(a) => match part.parse::<usize>().ok().and_then(|i| a.get(i)) {
                    Some(v) => v,
                    None => return Value::Null,
                },
                Value::Object(o) => match o.get(part) {
                    Some(v) => v,
                    None => return Value::Null,
                },
                _ => return Value::Null,
            };
        }
        cur.clone()
    }

    /// Evaluates `path | pipe:arg | …`.
    fn eval(&self, expr: &str) -> Value {
        let mut segments = split_pipes(expr).into_iter();
        let path = segments.next().unwrap_or_default();
        let mut value = self.lookup(&path);
        for seg in segments {
            let (name, arg) = match seg.split_once(':') {
                Some((n, a)) => (n.trim(), a.trim().trim_matches('"').trim_matches('\'')),
                None => (seg.trim(), ""),
            };
            value = apply_pipe(name, arg, value);
        }
        value
    }

    /// Substitutes bindings in a string. A string that is exactly one binding keeps its type.
    fn bind_str(&self, s: &str) -> Value {
        let t = s.trim();
        if let Some(inner) = t.strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) {
            if !inner.contains("{{") && !inner.contains("}}") {
                return self.eval(inner);
            }
        }
        if !s.contains("{{") {
            return Value::String(s.to_string());
        }
        let mut out = String::new();
        let mut rest = s;
        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            match after.find("}}") {
                Some(end) => {
                    out.push_str(&text_of(&self.eval(&after[..end])));
                    rest = &after[end + 2..];
                }
                None => {
                    out.push_str(&rest[start..]);
                    rest = "";
                    break;
                }
            }
        }
        out.push_str(rest);
        Value::String(out)
    }

    /// Recursively binds every string inside a JSON value.
    fn bind(&self, v: &Value) -> Value {
        match v {
            Value::String(s) => match self.bind_str(s) {
                Value::String(t) => Value::String(clip(&t)),
                other => other,
            },
            Value::Array(a) => Value::Array(a.iter().take(MAX_ROWS).map(|x| self.bind(x)).collect()),
            Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), self.bind(x))).collect()),
            other => other.clone(),
        }
    }

    fn text(&self, n: &Map<String, Value>, key: &str) -> String {
        n.get(key).map(|v| clip(&text_of(&self.bind(v)))).unwrap_or_default()
    }

    fn opt_text(&self, n: &Map<String, Value>, key: &str) -> Option<String> {
        let t = self.text(n, key);
        (!t.is_empty()).then_some(t)
    }

    fn one_of(&self, n: &Map<String, Value>, key: &str, allowed: &[&str], default: &str) -> String {
        let t = self.text(n, key).to_ascii_lowercase();
        if allowed.contains(&t.as_str()) { t } else { default.to_string() }
    }

    fn number(&self, n: &Map<String, Value>, key: &str, default: f64, lo: f64, hi: f64) -> f64 {
        n.get(key)
            .and_then(|v| num(&self.bind(v)))
            .filter(|x| x.is_finite())
            .unwrap_or(default)
            .clamp(lo, hi)
    }

    fn flag(&self, n: &Map<String, Value>, key: &str) -> bool {
        n.get(key).is_some_and(|v| truthy(&self.bind(v)))
    }

    /// `each`/`when` accept `model.items` or `{{model.items}}`, with pipes.
    fn expr(&self, s: &str) -> Value {
        let t = s.trim();
        let inner = t
            .strip_prefix("{{")
            .and_then(|r| r.strip_suffix("}}"))
            .unwrap_or(t);
        self.eval(inner)
    }

    fn event(&self, action: Option<&Value>, payload: Option<&Value>) -> Option<Value> {
        let action = action.and_then(Value::as_str)?;
        if !valid_action(action) {
            return None;
        }
        let mut p = payload.map(|p| self.bind(p)).unwrap_or(Value::Null);
        if p.to_string().len() > MAX_PAYLOAD_BYTES {
            p = Value::Null;
        }
        Some(json!({ "action": action, "payload": p }))
    }

    fn children(&mut self, v: Option<&Value>, path: &str, depth: usize) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(Value::Array(items)) = v {
            for (i, c) in items.iter().enumerate() {
                self.node(c, &format!("{path}[{i}]"), depth + 1, &mut out);
            }
        }
        out
    }

    fn node(&mut self, node: &Value, path: &str, depth: usize, out: &mut Vec<Value>) {
        if self.fatal.is_some() {
            return;
        }
        if depth > MAX_DEPTH {
            self.fail(format!("{path}: nested too deeply"));
            return;
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            self.fail("The interface has too many components after expanding its lists.".into());
            return;
        }
        let Some(n) = node.as_object() else { return };
        let ty = n.get("type").and_then(Value::as_str).unwrap_or("");
        match ty {
            "column" => {
                let children = self.children(n.get("children"), &format!("{path}.children"), depth);
                out.push(json!({
                    "type": "column",
                    "gap": self.number(n, "gap", 12.0, 0.0, 48.0),
                    "align": self.one_of(n, "align", &["start", "center", "end", "stretch"], "stretch"),
                    "children": children,
                }));
            }
            "row" => {
                let children = self.children(n.get("children"), &format!("{path}.children"), depth);
                out.push(json!({
                    "type": "row",
                    "gap": self.number(n, "gap", 12.0, 0.0, 48.0),
                    "wrap": self.flag(n, "wrap"),
                    "align": self.one_of(n, "align", &["start", "center", "end", "stretch"], "center"),
                    "justify": self.one_of(n, "justify", &["start", "center", "end", "between"], "start"),
                    "children": children,
                }));
            }
            "grid" => {
                let children = self.children(n.get("children"), &format!("{path}.children"), depth);
                out.push(json!({
                    "type": "grid",
                    "min": self.number(n, "min", 220.0, 120.0, 600.0),
                    "gap": self.number(n, "gap", 12.0, 0.0, 48.0),
                    "children": children,
                }));
            }
            "card" => {
                let children = self.children(n.get("children"), &format!("{path}.children"), depth);
                out.push(json!({
                    "type": "card",
                    "title": self.opt_text(n, "title"),
                    "subtitle": self.opt_text(n, "subtitle"),
                    "accent": self.one_of(n, "accent", ACCENTS, "mint"),
                    "children": children,
                }));
            }
            "section" => {
                let children = self.children(n.get("children"), &format!("{path}.children"), depth);
                out.push(json!({
                    "type": "section",
                    "title": self.text(n, "title"),
                    "children": children,
                }));
            }
            "tabs" => {
                let mut tabs = Vec::new();
                if let Some(Value::Array(items)) = n.get("tabs") {
                    for (i, t) in items.iter().take(8).enumerate() {
                        let label = t
                            .get("label")
                            .map(|l| clip(&text_of(&self.bind(l))))
                            .unwrap_or_default();
                        let children = self.children(t.get("children"), &format!("{path}.tabs[{i}].children"), depth + 1);
                        tabs.push(json!({ "label": label, "children": children }));
                    }
                }
                out.push(json!({ "type": "tabs", "tabs": tabs }));
            }
            "divider" => out.push(json!({ "type": "divider" })),
            "spacer" => out.push(json!({ "type": "spacer", "size": self.number(n, "size", 12.0, 0.0, 96.0) })),
            "text" => out.push(json!({
                "type": "text",
                "text": self.text(n, "text"),
                "style": self.one_of(n, "style", TEXT_STYLES, "body"),
                "tone": self.one_of(n, "tone", TONES, "normal"),
                "align": self.one_of(n, "align", &["start", "center", "end"], "start"),
            })),
            "stat" => out.push(json!({
                "type": "stat",
                "label": self.text(n, "label"),
                "value": self.text(n, "value"),
                "hint": self.opt_text(n, "hint"),
                "tone": self.one_of(n, "tone", TONES, "normal"),
            })),
            "progress" => out.push(json!({
                "type": "progress",
                "label": self.text(n, "label"),
                "value": self.number(n, "value", 0.0, 0.0, 1.0),
                "caption": self.opt_text(n, "caption"),
            })),
            "badge" => out.push(json!({
                "type": "badge",
                "text": self.text(n, "text"),
                "tone": self.one_of(n, "tone", TONES, "normal"),
            })),
            "link" => {
                let url = self.text(n, "url");
                if let Some(url) = safe_http_url(&url) {
                    let text = self.opt_text(n, "text").unwrap_or_else(|| url.clone());
                    out.push(json!({ "type": "link", "text": text, "url": url }));
                }
            }
            "list" => out.push(self.list(n)),
            "table" => out.push(self.table(n)),
            "chart" => out.push(self.chart(n)),
            "input" => {
                let kind = self.one_of(n, "kind", INPUT_KINDS, "text");
                let value = n.get("value").map(|v| self.bind(v)).unwrap_or(Value::Null);
                out.push(json!({
                    "type": "input",
                    "name": self.text(n, "name"),
                    "label": self.text(n, "label"),
                    "kind": kind,
                    "placeholder": self.opt_text(n, "placeholder"),
                    "value": text_of(&value),
                    "multiline": self.flag(n, "multiline"),
                    "live": self.flag(n, "live"),
                    "event": self.event(n.get("action"), None),
                }));
            }
            "select" => {
                let options = match n.get("options").map(|o| self.bind(o)) {
                    Some(Value::Array(items)) => items
                        .iter()
                        .take(100)
                        .map(|o| match o {
                            Value::Object(m) => {
                                let value = m.get("value").map(text_of).unwrap_or_default();
                                let label = m.get("label").map(text_of).filter(|l| !l.is_empty()).unwrap_or_else(|| value.clone());
                                json!({ "value": clip(&value), "label": clip(&label) })
                            }
                            other => json!({ "value": clip(&text_of(other)), "label": clip(&text_of(other)) }),
                        })
                        .collect::<Vec<_>>(),
                    _ => Vec::new(),
                };
                let value = n.get("value").map(|v| text_of(&self.bind(v))).unwrap_or_default();
                out.push(json!({
                    "type": "select",
                    "name": self.text(n, "name"),
                    "label": self.text(n, "label"),
                    "options": options,
                    "value": value,
                    "event": self.event(n.get("action"), None),
                }));
            }
            "toggle" => out.push(json!({
                "type": "toggle",
                "name": self.text(n, "name"),
                "label": self.text(n, "label"),
                "value": self.flag(n, "value"),
                "event": self.event(n.get("action"), None),
            })),
            "slider" => {
                let min = self.number(n, "min", 0.0, -1e9, 1e9);
                let max = self.number(n, "max", 100.0, -1e9, 1e9).max(min + f64::EPSILON);
                out.push(json!({
                    "type": "slider",
                    "name": self.text(n, "name"),
                    "label": self.text(n, "label"),
                    "min": min,
                    "max": max,
                    "step": self.number(n, "step", 1.0, 1e-6, 1e9),
                    "value": self.number(n, "value", min, min, max),
                    "event": self.event(n.get("action"), None),
                }));
            }
            "button" => {
                if let Some(event) = self.event(n.get("action"), n.get("payload")) {
                    out.push(json!({
                        "type": "button",
                        "label": self.text(n, "label"),
                        "style": self.one_of(n, "style", &["primary", "secondary", "danger"], "secondary"),
                        "confirm": self.opt_text(n, "confirm"),
                        "event": event,
                    }));
                }
            }
            "form" => {
                let children = self.children(n.get("children"), &format!("{path}.children"), depth);
                let submit = n.get("submit").and_then(Value::as_object);
                let event = submit.and_then(|s| self.event(s.get("action"), s.get("payload")));
                let label = submit.map(|s| self.text(s, "label")).unwrap_or_default();
                if let Some(event) = event {
                    out.push(json!({
                        "type": "form",
                        "children": children,
                        "submit": { "label": label, "event": event },
                    }));
                }
            }
            "file" => {
                if let Some(event) = self.event(n.get("action"), None) {
                    out.push(json!({
                        "type": "file",
                        "label": self.text(n, "label"),
                        "accept": self.opt_text(n, "accept"),
                        "multiple": self.flag(n, "multiple"),
                        "event": event,
                    }));
                }
            }
            "for" => {
                let each = n.get("each").and_then(Value::as_str).map(|e| self.expr(e)).unwrap_or(Value::Null);
                let var = n
                    .get("as")
                    .and_then(Value::as_str)
                    .filter(|v| valid_name(v))
                    .unwrap_or("item")
                    .to_string();
                let items: Vec<Value> = match each {
                    Value::Array(a) => a.into_iter().take(MAX_LOOP).collect(),
                    _ => Vec::new(),
                };
                let total = items.len();
                if let Some(template) = n.get("template") {
                    for (i, item) in items.into_iter().enumerate() {
                        self.vars.push((var.clone(), item));
                        self.vars.push(("loop".into(), json!({ "index": i, "number": i + 1, "first": i == 0, "last": i + 1 == total })));
                        self.node(template, &format!("{path}.template"), depth + 1, out);
                        self.vars.pop();
                        self.vars.pop();
                    }
                }
            }
            "if" => {
                let cond = n.get("when").and_then(Value::as_str).map(|w| truthy(&self.expr(w))).unwrap_or(false);
                let key = if cond { "then" } else { "else" };
                let nodes = self.children(n.get(key), &format!("{path}.{key}"), depth);
                out.extend(nodes);
            }
            _ => {}
        }
    }

    fn list(&mut self, n: &Map<String, Value>) -> Value {
        let mut items = Vec::new();
        let var = n
            .get("as")
            .and_then(Value::as_str)
            .filter(|v| valid_name(v))
            .unwrap_or("item")
            .to_string();
        let template = n.get("item").cloned().unwrap_or(Value::Null);
        let rows: Vec<Value> = if let Some(each) = n.get("each").and_then(Value::as_str) {
            match self.expr(each) {
                Value::Array(a) => a.into_iter().take(MAX_ROWS).collect(),
                _ => Vec::new(),
            }
        } else {
            Vec::new()
        };
        let build = |this: &Self, t: &Value| -> Value {
            let Some(o) = t.as_object() else { return Value::Null };
            let title = this.text(o, "title");
            if title.is_empty() && this.text(o, "subtitle").is_empty() {
                return Value::Null;
            }
            json!({
                "title": title,
                "subtitle": this.opt_text(o, "subtitle"),
                "trailing": this.opt_text(o, "trailing"),
                "icon": this.opt_text(o, "icon").map(|i| i.chars().take(4).collect::<String>()),
                "tone": this.one_of(o, "tone", TONES, "normal"),
                "event": this.event(o.get("action"), o.get("payload")),
            })
        };
        if n.get("each").is_some() {
            let total = rows.len();
            for (i, row) in rows.into_iter().enumerate() {
                self.vars.push((var.clone(), row));
                self.vars.push(("loop".into(), json!({ "index": i, "number": i + 1, "first": i == 0, "last": i + 1 == total })));
                let item = build(self, &template);
                self.vars.pop();
                self.vars.pop();
                if !item.is_null() {
                    items.push(item);
                }
            }
        } else if let Some(Value::Array(static_items)) = n.get("items") {
            for t in static_items.iter().take(MAX_ROWS) {
                let item = build(self, t);
                if !item.is_null() {
                    items.push(item);
                }
            }
        }
        json!({ "type": "list", "items": items, "empty": self.opt_text(n, "empty") })
    }

    fn table(&mut self, n: &Map<String, Value>) -> Value {
        let columns: Vec<&Value> = n
            .get("columns")
            .and_then(Value::as_array)
            .map(|c| c.iter().take(12).collect())
            .unwrap_or_default();
        let header: Vec<Value> = columns
            .iter()
            .map(|c| {
                let align = c.get("align").and_then(Value::as_str).filter(|a| matches!(*a, "start" | "center" | "end" | "right" | "left")).unwrap_or("start");
                let align = match align {
                    "right" => "end",
                    "left" => "start",
                    a => a,
                };
                json!({ "label": clip(c.get("label").and_then(Value::as_str).unwrap_or("")), "align": align })
            })
            .collect();
        let rows = match n.get("rows").map(|r| self.bind(r)) {
            Some(Value::Array(rows)) => rows,
            _ => Vec::new(),
        };
        let body: Vec<Value> = rows
            .iter()
            .take(MAX_ROWS)
            .map(|row| {
                Value::Array(
                    columns
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let key = c.get("key").map(text_of).unwrap_or_default();
                            let cell = match row {
                                Value::Object(o) => o.get(&key).cloned().unwrap_or(Value::Null),
                                Value::Array(a) => a.get(i).cloned().unwrap_or(Value::Null),
                                other => other.clone(),
                            };
                            let format = c.get("format").and_then(Value::as_str).filter(|f| FORMATS.contains(f)).unwrap_or("text");
                            Value::String(clip(&format_value(&cell, format)))
                        })
                        .collect(),
                )
            })
            .collect();
        json!({ "type": "table", "columns": header, "rows": body, "empty": self.opt_text(n, "empty") })
    }

    fn chart(&mut self, n: &Map<String, Value>) -> Value {
        let data = n.get("data").map(|d| self.bind(d)).unwrap_or(Value::Null);
        let labels: Vec<String> = data
            .get("labels")
            .and_then(Value::as_array)
            .map(|l| l.iter().take(MAX_POINTS).map(|x| text_of(x).chars().take(64).collect()).collect())
            .unwrap_or_default();
        let mut series = Vec::new();
        let mut points = 0usize;
        if let Some(Value::Array(all)) = data.get("series") {
            for s in all.iter().take(8) {
                let name: String = s.get("name").map(text_of).unwrap_or_default().chars().take(40).collect();
                let values: Vec<f64> = s
                    .get("values")
                    .and_then(Value::as_array)
                    .map(|v| {
                        v.iter()
                            .take(MAX_POINTS)
                            .map(|x| num(x).filter(|f| f.is_finite()).unwrap_or(0.0))
                            .collect()
                    })
                    .unwrap_or_default();
                points += values.len();
                if points > MAX_POINTS {
                    break;
                }
                series.push(json!({ "name": name, "values": values }));
            }
        }
        json!({
            "type": "chart",
            "kind": self.one_of(n, "kind", CHART_KINDS, "bar"),
            "title": self.opt_text(n, "title"),
            "format": self.one_of(n, "format", &["number", "money", "percent"], "number"),
            "labels": labels,
            "series": series,
        })
    }
}

/// Splits `a | b:c | d` on pipes that are not inside quotes.
fn split_pipes(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in expr.chars() {
        match (c, quote) {
            ('"' | '\'', None) => {
                quote = Some(c);
                cur.push(c);
            }
            (q, Some(open)) if q == open => {
                quote = None;
                cur.push(c);
            }
            ('|', None) => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            (c, _) => cur.push(c),
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn safe_http_url(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    (matches!(u.scheme(), "http" | "https") && u.host_str().is_some()).then(|| u.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppInfo<'static> {
        AppInfo { name: "Tip helper" }
    }

    fn tip_doc() -> Value {
        json!({
            "canvas": 1,
            "title": "Tip helper",
            "root": { "type": "column", "gap": 16, "children": [
                { "type": "text", "text": "Today is {{model.today}}", "style": "caption" },
                { "type": "form", "children": [
                    { "type": "input", "name": "bill", "label": "Bill", "kind": "number" },
                    { "type": "slider", "name": "pct", "label": "Tip %", "min": 10, "max": 30, "value": 18 }
                ], "submit": { "label": "Save", "action": "calc" } },
                { "type": "grid", "children": [
                    { "type": "stat", "label": "Saved", "value": "{{model.count}}" },
                    { "type": "stat", "label": "Average tip", "value": "{{model.avg | money}}" }
                ]},
                { "type": "if", "when": "model.error", "then": [
                    { "type": "text", "text": "{{model.error}}", "tone": "bad" }
                ]},
                { "type": "list", "each": "model.history", "as": "h", "empty": "Nothing yet",
                  "item": { "title": "{{h.on | date}}", "subtitle": "Bill {{h.bill | money}}",
                            "trailing": "{{h.tip | money}}", "action": "remove", "payload": { "id": "{{h.id}}", "row": "{{loop.number}}" } } },
                { "type": "chart", "kind": "bar", "title": "Tips", "data": "{{model.chart}}", "format": "money" }
            ]}
        })
    }

    fn model() -> Value {
        json!({
            "today": "December 8, 2026", "count": 2, "avg": 14.5, "error": "",
            "history": [
                { "id": "a1", "on": "2026-12-01", "bill": 80, "tip": 14.4 },
                { "id": "b2", "on": "2026-12-07", "bill": 1234.5, "tip": 14.6 }
            ],
            "chart": { "labels": ["Dec 1", "Dec 7"], "series": [{ "name": "Tip", "values": [14.4, 14.6] }] }
        })
    }

    #[test]
    fn a_valid_document_has_no_problems() {
        assert_eq!(validate(&tip_doc()), Vec::<String>::new());
    }

    #[test]
    fn bindings_become_concrete_values() {
        let tree = resolve(&tip_doc(), &model(), &app()).unwrap();
        assert_eq!(tree["canvas"], 1);
        assert_eq!(tree["title"], "Tip helper");
        let kids = tree["root"]["children"].as_array().unwrap();
        assert_eq!(kids[0]["text"], "Today is December 8, 2026");
        // A typed whole-value binding and a formatted pipe.
        assert_eq!(kids[2]["children"][0]["value"], "2");
        assert_eq!(kids[2]["children"][1]["value"], "$14.50");
        // `if` with a falsy value leaves nothing behind.
        assert!(!kids.iter().any(|k| k["type"] == "if" || k["type"] == "text" && k["tone"] == "bad"));
        // The form carries its submit event.
        assert_eq!(kids[1]["type"], "form");
        assert_eq!(kids[1]["submit"]["event"]["action"], "calc");
        // List rows: formatted, with a per-row event whose payload was bound.
        let items = kids[3]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["title"], "Dec 1, 2026");
        assert_eq!(items[1]["subtitle"], "Bill $1,234.50");
        assert_eq!(items[1]["event"]["action"], "remove");
        assert_eq!(items[1]["event"]["payload"]["id"], "b2");
        assert_eq!(items[1]["event"]["payload"]["row"], 2);
        // Chart data is sanitised into plain numbers.
        assert_eq!(kids[4]["series"][0]["values"], json!([14.4, 14.6]));
        assert_eq!(kids[4]["format"], "money");
    }

    /// Writes a resolved tree for client developers: `CHALK_DUMP_CANVAS=/path/tree.json cargo test dump_fixture`.
    #[test]
    fn dump_fixture() {
        if let Ok(path) = std::env::var("CHALK_DUMP_CANVAS") {
            let tree = resolve(&tip_doc(), &model(), &app()).unwrap();
            std::fs::write(path, serde_json::to_vec_pretty(&tree).unwrap()).unwrap();
        }
    }

    #[test]
    fn conditions_and_loops_expand_inline() {
        let doc = json!({ "canvas": 1, "root": { "type": "column", "children": [
            { "type": "if", "when": "model.error", "then": [{ "type": "text", "text": "{{model.error}}" }], "else": [{ "type": "text", "text": "fine" }] },
            { "type": "for", "each": "model.names", "as": "n", "template": { "type": "badge", "text": "{{loop.number}}. {{n | upper}}" } }
        ]}});
        let ok = resolve(&doc, &json!({ "names": ["ada", "grace"], "error": "" }), &app()).unwrap();
        let kids = ok["root"]["children"].as_array().unwrap();
        assert_eq!(kids.len(), 3);
        assert_eq!(kids[0]["text"], "fine");
        assert_eq!(kids[2]["text"], "2. GRACE");
        let bad = resolve(&doc, &json!({ "names": [], "error": "Oops" }), &app()).unwrap();
        assert_eq!(bad["root"]["children"][0]["text"], "Oops");
        assert_eq!(bad["root"]["children"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn table_cells_are_formatted_on_the_server() {
        let doc = json!({ "canvas": 1, "root": { "type": "table",
            "columns": [{ "key": "name", "label": "Name" }, { "key": "amt", "label": "Amount", "format": "money", "align": "right" },
                        { "key": "share", "label": "Share", "format": "percent" }],
            "rows": "{{model.rows}}", "empty": "None" }});
        let t = resolve(&doc, &json!({ "rows": [{ "name": "Rent", "amt": 1200, "share": 0.4125 }, { "name": "Tea", "amt": -3.5, "share": 0.01 }] }), &app()).unwrap();
        assert_eq!(t["root"]["columns"][1]["align"], "end");
        assert_eq!(t["root"]["rows"][0], json!(["Rent", "$1,200.00", "41.3%"]));
        assert_eq!(t["root"]["rows"][1][1], "-$3.50");
    }

    #[test]
    fn unknown_components_and_bad_structure_are_reported_with_hints() {
        let doc = json!({ "canvas": 1, "root": { "type": "column", "children": [
            { "type": "tabel", "columns": [] },
            { "type": "button", "label": "Go", "action": "has spaces" },
            { "type": "input", "name": "a" }, { "type": "input", "name": "a" },
            { "type": "form", "children": [] },
            { "type": "list" }
        ]}});
        let problems = validate(&doc).join("\n");
        assert!(problems.contains("unknown component \"tabel\" (did you mean \"table\"?)"), "{problems}");
        assert!(problems.contains("action \"has spaces\""), "{problems}");
        assert!(problems.contains("used twice"), "{problems}");
        assert!(problems.contains("`submit`"), "{problems}");
        assert!(problems.contains("`each`"), "{problems}");
        assert!(validate(&json!({ "canvas": 2, "root": {} })).iter().any(|p| p.contains("`canvas` must be 1")));
        assert!(resolve(&doc, &json!({}), &app()).is_err());
    }

    #[test]
    fn nothing_executable_survives_resolution() {
        let doc = json!({ "canvas": 1, "root": { "type": "column", "children": [
            { "type": "link", "text": "bad", "url": "javascript:alert(1)" },
            { "type": "link", "text": "file", "url": "file:///etc/passwd" },
            { "type": "link", "text": "ok", "url": "https://example.com/a?b=1" },
            { "type": "text", "text": "<script>alert(1)</script>{{model.x}}" },
            { "type": "button", "label": "Go", "action": "go", "payload": { "q": "{{model.x}}" }, "onclick": "evil()" }
        ]}});
        let t = resolve(&doc, &json!({ "x": "<img src=x onerror=alert(1)>" }), &app()).unwrap();
        let kids = t["root"]["children"].as_array().unwrap();
        // Only the https link remains.
        assert_eq!(kids.iter().filter(|k| k["type"] == "link").count(), 1);
        assert_eq!(kids[0]["url"], "https://example.com/a?b=1");
        // Text is data, passed through verbatim for the client to draw as plain text.
        assert!(kids[1]["text"].as_str().unwrap().starts_with("<script>"));
        // Unknown props such as onclick are not copied.
        assert!(kids[2].get("onclick").is_none());
        assert_eq!(kids[2]["event"]["payload"]["q"], "<img src=x onerror=alert(1)>");
    }

    #[test]
    fn expansion_is_bounded() {
        let doc = json!({ "canvas": 1, "root": { "type": "column", "children": [
            { "type": "for", "each": "model.a", "as": "x", "template": { "type": "column", "children": [
                { "type": "for", "each": "model.a", "as": "y", "template": { "type": "text", "text": "{{x}}{{y}}" } }
            ]}}
        ]}});
        let big: Vec<i32> = (0..200).collect();
        let err = resolve(&doc, &json!({ "a": big }), &app()).unwrap_err();
        assert!(err.contains("too many components"), "{err}");
    }

    #[test]
    fn pipes_format_values() {
        let r = Resolver { model: &json!({}), app: &json!({}), vars: vec![("v".into(), json!(0.125))], nodes: 0, fatal: None };
        assert_eq!(r.eval("v | percent"), json!("12.5%"));
        assert_eq!(r.eval("v | pct"), json!("0.1%"));
        assert_eq!(r.eval("v | round:2"), json!(0.13));
        assert_eq!(r.eval("model.missing | default:none"), json!("none"));
        assert_eq!(r.eval("v | eq:0.125"), json!(true));
        assert_eq!(r.bind_str("{{ v | number:3 }} and {{ v | not }}"), json!("0.125 and false"));
        assert_eq!(r.bind_str("{{ model.nothing }}"), Value::Null);
        assert_eq!(split_pipes("a | default:\"x | y\" | upper"), vec!["a", "default:\"x | y\"", "upper"]);
    }
}
