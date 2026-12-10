//! Designing and building a generated tool: validate the design, have a model write the Rust,
//! compile it in the sandbox, independently validate the artifact as a `tool`, check that its
//! real imports are a subset of what the design asked for, and run every example against canned
//! answers. Failures go back to the model as problems to fix, for a bounded number of attempts.
//!
//! Nothing is registered here: the caller decides what a built version means (first activation,
//! pending approval, probation) using `spec::review`.

use std::sync::Arc;

use chalk_sandbox::launcher::validate_component;
use chalk_sandbox::lint;
use chalk_sandbox::policy::{BuildKind, BuildLimits, is_approved_package};
use chalk_sandbox::protocol::{ArtifactReport, BuildRequest};
use serde_json::{Value, json};

use super::net::RequestedHosts;
use super::prompts;
use super::runtime::check_example;
use super::schema;
use super::spec::{
    Example, MockHttp, NetworkItem, Reasoned, Requested, ToolMeta, VersionMeta, is_tool_capability, slugify, valid_connection_id,
    valid_host_pattern,
};
use crate::build::generate::CodeModel;
use crate::usage::Metric;
use crate::AppState;

const MAX_PACKAGES: usize = 4;

/// A complete design for one version of a tool, as Chalk proposed it.
#[derive(Clone, Debug)]
pub struct ToolDesign {
    pub name: String,
    pub description: String,
    pub icon: String,
    pub tags: Vec<String>,
    pub behavior: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub requested: Requested,
    pub examples: Vec<Example>,
    pub packages: Vec<String>,
    pub note: String,
}

impl ToolDesign {
    /// The version record this design would produce (before it has been built).
    pub fn version_stub(&self, n: u32) -> VersionMeta {
        VersionMeta {
            n,
            description: self.description.clone(),
            requested: self.requested.clone(),
            input_schema: self.input_schema.clone(),
            output_schema: self.output_schema.clone(),
            examples: self.examples.clone(),
            behavior: self.behavior.clone(),
            packages: self.packages.clone(),
            note: self.note.clone(),
            ..Default::default()
        }
    }

    pub fn declared(&self) -> RequestedHosts {
        RequestedHosts {
            network: self.requested.network.clone(),
            connections: self.requested.connections.iter().map(|c| c.id.clone()).collect(),
        }
    }
}

fn str_field(args: &Value, key: &str, max: usize) -> String {
    args.get(key).and_then(Value::as_str).unwrap_or("").trim().chars().take(max).collect()
}

fn text_list(args: &Value, key: &str, max_items: usize, max_len: usize) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().chars().take(max_len).collect::<String>())
                .filter(|s: &String| !s.is_empty())
                .take(max_items)
                .collect()
        })
        .unwrap_or_default()
}

fn reasoned_list(args: &Value, key: &str) -> Vec<(String, String)> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| {
                    let id = v.as_str().unwrap_or("");
                    if !id.is_empty() {
                        return Some((id.trim().to_string(), String::new()));
                    }
                    let id = v["id"].as_str()?.trim().to_string();
                    let reason = v["reason"].as_str().unwrap_or("").trim().chars().take(240).collect();
                    (!id.is_empty()).then_some((id, reason))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn network_list(args: &Value) -> Result<Vec<NetworkItem>, String> {
    let Some(arr) = args.get("permissions").and_then(|p| p.get("network")).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out: Vec<NetworkItem> = Vec::new();
    for item in arr.iter().take(24) {
        let host = item["host"].as_str().unwrap_or("").trim().to_ascii_lowercase();
        if !valid_host_pattern(&host) {
            return Err(format!("`{host}` is not a valid host for a tool to ask for. Use a host name like `api.example.com`, optionally with a port, and no scheme or path."));
        }
        let write = item["write"].as_bool().unwrap_or(false);
        let reason = item["reason"].as_str().unwrap_or("").trim().chars().take(240).collect();
        match out.iter_mut().find(|n| n.host == host) {
            Some(existing) => {
                existing.write |= write;
                if existing.reason.is_empty() {
                    existing.reason = reason;
                }
            }
            None => out.push(NetworkItem { host, write, reason }),
        }
    }
    Ok(out)
}

fn examples_from(args: &Value) -> Result<Vec<Example>, String> {
    let Some(arr) = args.get("examples").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (i, item) in arr.iter().take(8).enumerate() {
        let name = item["name"].as_str().unwrap_or("").trim();
        let name = if name.is_empty() { format!("Example {}", i + 1) } else { name.chars().take(80).collect() };
        let input = item.get("input").cloned().unwrap_or(Value::Null);
        if !input.is_object() {
            return Err(format!("Example `{name}`: its input must be a JSON object."));
        }
        let mut mock_http = Vec::new();
        if let Some(mocks) = item["mockHttp"].as_array() {
            for m in mocks.iter().take(8) {
                let url = m["url"].as_str().unwrap_or("").trim().to_string();
                if url.is_empty() {
                    return Err(format!("Example `{name}`: a canned web answer needs a url."));
                }
                mock_http.push(MockHttp {
                    url,
                    status: m["status"].as_u64().unwrap_or(200).min(599) as u16,
                    json: m.get("json").cloned().filter(|v| !v.is_null()),
                    body: m["body"].as_str().map(str::to_string),
                });
            }
        }
        out.push(Example {
            name,
            input,
            expect: item.get("expect").cloned().filter(|v| !v.is_null()),
            expect_error: item["expectError"].as_bool().unwrap_or(false),
            mock_http,
            mock_calendar: item["mockCalendar"].as_array().cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Parse and validate a design from model-supplied arguments. `base` supplies inherited fields
/// for an update (its schemas, examples, permissions, behaviour).
pub fn design_from_args(args: &Value, base: Option<&VersionMeta>, base_identity: Option<(&str, &str)>, require_examples: bool) -> Result<ToolDesign, String> {
    let input_schema = pick_schema(args, "inputSchema", base, true);
    let output_schema = pick_schema(args, "outputSchema", base, false);

    let name = {
        let n = str_field(args, "name", 80);
        if n.is_empty() {
            base_identity.map(|(n, _)| n.to_string()).unwrap_or_default()
        } else {
            n
        }
    };
    let description = {
        let d = str_field(args, "description", 600);
        if d.is_empty() {
            base_identity.map(|(_, d)| d.to_string()).unwrap_or_default()
        } else {
            d
        }
    };
    if name.is_empty() {
        return Err("A tool needs a short name.".into());
    }
    if description.is_empty() {
        return Err("A tool needs a description: what it does, in one or two sentences Chalk can use to decide when to call it.".into());
    }
    let behavior_arg = str_field(args, "behavior", 4000);
    let behavior = if behavior_arg.is_empty() {
        base.map(|b| b.behavior.clone()).unwrap_or_default()
    } else {
        behavior_arg
    };
    if behavior.is_empty() {
        return Err("A tool needs behaviour notes: concretely what it does step by step, what it returns, and how it handles failures.".into());
    }

    for (label, schema) in [("input", &input_schema), ("output", &output_schema)] {
        let problems = schema::check_schema(schema);
        if !problems.is_empty() {
            return Err(format!("The {label} schema is not usable: {}", problems.join(" ")));
        }
    }

    // Permissions: capabilities are the tool-safe set (network is per-host, below).
    let mut requested = Requested::default();
    if args.get("permissions").is_some() {
        for (id, reason) in reasoned_list(&args["permissions"], "capabilities") {
            if id == "network" {
                return Err("List web hosts under permissions.network instead of a `network` capability.".into());
            }
            if !is_tool_capability(&id) {
                return Err(format!("`{id}` is not a capability a generated tool may ask for. Allowed: storage, ai, integrations. (Tools may never notify or schedule anything.)"));
            }
            if !requested.capabilities.iter().any(|c| c.id == id) {
                requested.capabilities.push(Reasoned { id, reason });
            }
        }
        requested.network = network_list(args)?;
        for (id, reason) in reasoned_list(&args["permissions"], "connections") {
            let id = id.trim().to_ascii_lowercase();
            if !valid_connection_id(&id) {
                return Err(format!("`{id}` is not a valid connection id. Use lower-case letters, digits, _ or -, starting with a letter."));
            }
            if !requested.connections.iter().any(|c| c.id == id) {
                requested.connections.push(Reasoned { id, reason });
            }
        }
    } else if let Some(b) = base {
        requested = b.requested.clone();
    }

    let examples_arg = examples_from(args).unwrap_or_default();
    let examples = if !examples_arg.is_empty() {
        examples_arg
    } else if let Some(b) = base {
        b.examples.clone()
    } else {
        Vec::new()
    };
    if require_examples && examples.len() < 2 {
        return Err("A tool needs at least two examples (concrete inputs with the result they should produce, and canned web answers where it uses the network). Examples are how the tool is tested before it may run.".into());
    }
    if examples.len() > 8 {
        return Err("Keep a tool to at most eight examples.".into());
    }

    let packages = {
        let given = text_list(args, "packages", MAX_PACKAGES, 40);
        for p in &given {
            if !is_approved_package(p) {
                return Err(format!("Package `{p}` is not available to generated tools. Available: csv, stats."));
            }
        }
        if given.is_empty() {
            base.map(|b| b.packages.clone()).unwrap_or_default()
        } else {
            given
        }
    };

    Ok(ToolDesign {
        name,
        description,
        icon: {
            let i = str_field(args, "icon", 8);
            if i.is_empty() { "wrench".into() } else { i.chars().filter(|c| !c.is_control()).collect() }
        },
        tags: text_list(args, "tags", 8, 32),
        behavior,
        input_schema,
        output_schema,
        requested,
        examples,
        packages,
        note: str_field(args, "note", 300),
    })
}

fn pick_schema(args: &Value, key: &str, base: Option<&VersionMeta>, input: bool) -> Value {
    if let Some(v) = args.get(key) {
        if !v.is_null() {
            return v.clone();
        }
    }
    match base {
        Some(b) => {
            let v = if input { &b.input_schema } else { &b.output_schema };
            if v.is_object() { v.clone() } else { json!({ "type": "object", "properties": {} }) }
        }
        None => json!({ "type": "object", "properties": {} }),
    }
}

/// The tool id for a design name, made unique against the person's existing tools.
pub fn design_id(name: &str, existing: &[ToolMeta]) -> String {
    let base = slugify(name);
    let mut id = base.clone();
    let mut n = 2;
    while existing.iter().any(|t| t.id == id) {
        id = format!("{base}_{n}");
        n += 1;
    }
    id
}

/// A cheap guard against Chalk building a second copy of a tool it already has: same id, or a
/// name whose words are a subset of an existing tool's name (in either direction).
pub fn overlapping(name: &str, existing: &[ToolMeta]) -> Option<ToolMeta> {
    let words = |s: &str| -> std::collections::BTreeSet<String> {
        s.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| w.len() >= 3)
            .map(str::to_string)
            .collect()
    };
    let mine = words(name);
    if mine.is_empty() {
        return None;
    }
    existing
        .iter()
        .find(|t| {
            let theirs = words(&t.name);
            !theirs.is_empty() && (mine.is_subset(&theirs) || theirs.is_subset(&mine))
        })
        .cloned()
}

fn build_limits(st: &AppState, user: &str) -> BuildLimits {
    let b = st.usage.limits_for(user).build;
    BuildLimits { max_source_bytes: b.source_kb * 1024, compile_secs: b.compile_seconds, ..BuildLimits::default() }
}

fn rust_block(text: &str) -> Option<String> {
    for fence in ["```rust", "```"] {
        if let Some(start) = text.find(fence) {
            let after = &text[start + fence.len()..];
            if let Some(end) = after.find("```") {
                let code = after[..end].trim();
                if code.contains("export_tool") || code.contains("use chalk_sdk") {
                    return Some(code.to_string());
                }
            }
        }
    }
    let trimmed = text.trim();
    (trimmed.contains("export_tool") && trimmed.contains("fn run")).then(|| trimmed.to_string())
}

/// A built and example-tested version, ready to register.
pub struct BuiltTool {
    pub source: String,
    pub component: Vec<u8>,
    pub report: ArtifactReport,
}

fn static_problems(source: &str, limits: &BuildLimits) -> Vec<String> {
    lint::check(source, limits.max_source_bytes)
        .iter()
        .filter(|d| d.level != "warning")
        .map(|d| format!("Rust: {} (line {})", d.message, d.line.unwrap_or(0)))
        .collect()
}

/// Build one version of a tool: generate, compile, validate, test the examples, repair.
/// `old` is the current version (source + examples) when updating: the new program must still
/// pass the old examples, tested against the union of old and new declared hosts.
pub async fn build_version(
    st: &Arc<AppState>,
    user: &str,
    model: &dyn CodeModel,
    design: &ToolDesign,
    old: Option<(&VersionMeta, &str)>,
) -> Result<BuiltTool, String> {
    let limits = build_limits(st, user);
    let attempts = st.usage.limits_for(user).build.generation_attempts.clamp(1, 6) as usize;
    let stub = design.version_stub(0);

    // The union declared set lets regression examples for the old version keep working.
    let mut union_declared = design.declared();
    if let Some((old_v, _)) = old {
        for n in &old_v.requested.network {
            if !union_declared.network.iter().any(|x| x.host == n.host) {
                union_declared.network.push(n.clone());
            }
        }
        for c in &old_v.requested.connections {
            if !union_declared.connections.contains(&c.id) {
                union_declared.connections.push(c.id.clone());
            }
        }
    }
    let new_names: std::collections::BTreeSet<&str> = design.examples.iter().map(|e| e.name.as_str()).collect();
    let regression: Vec<Example> = old
        .map(|(old_v, _)| old_v.examples.iter().filter(|e| !new_names.contains(e.name.as_str())).cloned().collect())
        .unwrap_or_default();

    // Prompt design: previous examples are part of the brief for an update.
    let mut prompt_design = design.clone();
    if !regression.is_empty() {
        prompt_design.examples = design.examples.iter().cloned().chain(regression.iter().cloned()).collect();
    }

    let mut messages = vec![
        json!({ "role": "system", "content": prompts::SYSTEM }),
        json!({ "role": "user", "content": prompts::new_tool_request(&prompt_design, old.map(|(_, s)| s)) }),
    ];

    let mut last_problems: Vec<String> = Vec::new();
    for _attempt in 1..=attempts {
        let reply = model
            .generate(messages.clone())
            .await
            .map_err(|e| format!("Chalk's model could not write the tool: {e}"))?;
        let Some(source) = rust_block(&reply) else {
            last_problems = vec!["The reply did not contain a ```rust program using export_tool!.".into()];
            messages.push(json!({ "role": "assistant", "content": reply.chars().take(4000).collect::<String>() }));
            messages.push(json!({ "role": "user", "content": prompts::repair_request(&last_problems) }));
            continue;
        };
        let mut problems = static_problems(&source, &limits);
        let mut component: Option<Vec<u8>> = None;
        let mut report: Option<ArtifactReport> = None;
        if problems.is_empty() {
            if let Err(hit) = st.usage.consume(user, Metric::BuildCompiles, 1) {
                return Err(hit.message());
            }
            let resp = st
                .build
                .compile(
                    &st.http,
                    BuildRequest { source: source.clone(), packages: design.packages.clone(), limits: Some(limits.clone()), kind: BuildKind::Tool },
                )
                .await;
            if let Some(e) = resp.error.filter(|_| !resp.ok) {
                return Err(format!("The builder couldn't compile the tool: {e}"));
            }
            if !resp.ok {
                problems = resp
                    .diagnostics
                    .iter()
                    .filter(|d| d.level != "warning")
                    .map(|d| format!("Rust {}: {}", d.level, d.message))
                    .collect();
                if problems.is_empty() {
                    problems.push("The program did not compile.".into());
                }
            } else {
                let bytes = base64::decode(resp.component_b64.unwrap_or_default())
                    .map_err(|_| "The builder returned an unreadable program.".to_string())?;
                let exe = st
                    .build
                    .exe
                    .clone()
                    .ok_or_else(|| "Generated tools can't be built on this server: the sandbox helper is not installed.".to_string())?;
                let bytes_for_validation = bytes.clone();
                let validated = tokio::task::spawn_blocking(move || validate_component(&exe, &bytes_for_validation, false, BuildKind::Tool))
                    .await
                    .map_err(|e| format!("Validation could not run: {e}"))?
                    .map_err(|e| e)?;
                if !validated.ok {
                    problems.push(format!("Validation: {}", validated.error.unwrap_or_default()));
                } else if let Some(rep) = validated.report {
                    // The compiled program's real imports are the truth; they must not exceed
                    // what the design declared.
                    let allowed = design.requested.sandbox_capabilities();
                    let undeclared: Vec<String> = rep
                        .capabilities
                        .iter()
                        .filter(|c| !allowed.iter().any(|a| a.id() == c.as_str()))
                        .cloned()
                        .collect();
                    if !undeclared.is_empty() {
                        problems.push(format!(
                            "The program uses capabilities the design did not declare: {}. Either remove that code or declare it (the person will be asked to approve it).",
                            undeclared.join(", ")
                        ));
                    } else {
                        component = Some(bytes);
                        report = Some(rep);
                    }
                }
            }
        }
        if problems.is_empty() {
            if let (Some(component), Some(report)) = (component, report) {
                let mut all_problems = Vec::new();
                for ex in &design.examples {
                    all_problems.extend(check_example(st, user, &component, &stub, ex, &design.declared()).await);
                }
                for ex in &regression {
                    all_problems.extend(check_example(st, user, &component, &stub, ex, &union_declared).await);
                }
                if all_problems.is_empty() {
                    return Ok(BuiltTool { source, component, report });
                }
                problems = all_problems;
            }
        }
        last_problems = problems;
        messages.push(json!({ "role": "assistant", "content": reply.chars().take(8000).collect::<String>() }));
        messages.push(json!({ "role": "user", "content": prompts::repair_request(&last_problems) }));
    }
    Err(format!(
        "Chalk tried {attempts} times to build this tool and could not get it right: {}",
        last_problems.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> Value {
        json!({
            "name": "Vortice CPU check",
            "description": "Reports CPU usage from the Vortice metrics API.",
            "behavior": "GET /v1/metrics with the vortice connection, report cpuPercent and whether it exceeds the threshold.",
            "inputSchema": { "type": "object", "properties": { "threshold": { "type": "number", "minimum": 0, "maximum": 100 } } },
            "outputSchema": { "type": "object", "properties": { "cpuPercent": { "type": "number" }, "high": { "type": "boolean" } }, "required": ["cpuPercent", "high"] },
            "permissions": {
                "capabilities": [{ "id": "storage", "reason": "remember the threshold" }],
                "network": [{ "host": "api.vortice.app", "write": false, "reason": "read metrics" }],
                "connections": [{ "id": "vortice", "reason": "API key" }]
            },
            "examples": [
                { "name": "busy", "input": { "threshold": 85 }, "expect": { "high": true }, "mockHttp": [{ "url": "https://api.vortice.app/v1/metrics", "json": { "cpu_percent": 91 } }] },
                { "name": "quiet", "input": {}, "expect": { "high": false }, "mockHttp": [{ "url": "https://api.vortice.app/v1/metrics", "json": { "cpu_percent": 12 } }] }
            ]
        })
    }

    #[test]
    fn designs_are_validated() {
        let d = design_from_args(&args(), None, None, true).unwrap();
        assert_eq!(d.requested.network[0].host, "api.vortice.app");
        assert_eq!(d.examples.len(), 2);
        // One example is not enough, bad schemas and undeclared kinds are refused.
        let mut one = args();
        one["examples"] = json!([{ "name": "x", "input": {} }]);
        assert!(design_from_args(&one, None, None, true).unwrap_err().contains("at least two"));
        let mut bad = args();
        bad["inputSchema"] = json!({ "type": "string" });
        assert!(design_from_args(&bad, None, None, true).unwrap_err().contains("input schema"));
        let mut bad = args();
        bad["permissions"]["capabilities"] = json!([{ "id": "notify" }]);
        assert!(design_from_args(&bad, None, None, true).unwrap_err().contains("notify"));
        let mut bad = args();
        bad["permissions"]["network"] = json!([{ "host": "https://api.example.com/x" }]);
        assert!(design_from_args(&bad, None, None, true).unwrap_err().contains("valid host"));
    }

    #[test]
    fn updates_inherit_what_they_do_not_restate() {
        let base = design_from_args(&args(), None, None, true).unwrap().version_stub(1);
        let upd = json!({ "behavior": "Now also report memory." });
        let d = design_from_args(&upd, Some(&base), Some(("Vortice CPU check", base.description.as_str())), false).unwrap();
        assert_eq!(d.behavior, "Now also report memory.");
        assert_eq!(d.description, base.description);
        assert_eq!(d.examples.len(), 2);
        assert_eq!(d.requested.network.len(), 1);
    }

    #[test]
    fn ids_and_overlap_are_sensible() {
        let existing = vec![ToolMeta { id: "vortice_cpu_check".into(), name: "Vortice CPU check".into(), ..Default::default() }];
        assert_eq!(design_id("Vortice CPU check", &existing), "vortice_cpu_check_2");
        assert!(overlapping("Vortice CPU", &existing).is_some());
        assert!(overlapping("Study planner", &existing).is_none());
        let src = "```rust\nuse chalk_sdk::prelude::*;\nexport_tool!(X);\n```";
        assert!(rust_block(src).unwrap().contains("export_tool"));
    }
}
