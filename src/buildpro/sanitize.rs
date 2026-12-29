//! Everything an agent sends is checked again here, before it is stored or shown.
//!
//! The agent is trusted to enforce its own rules (ask the person before sensitive files, never send
//! secrets silently), and this is the second line: paths must be sane relative paths, sensitive
//! files can never appear in a diff (their sections are cut out and the path is listed as "content
//! hidden"), free text has a size limit and loses control characters and private-key blocks, and
//! lists are bounded. A malicious or buggy agent can therefore make the server store *less*, never
//! something unsafe.

use chalk_protocol::{
    AgentEvent, Approval, ApprovalField, ApprovalForm, ApprovalOption, CheckResult, DiffPayload, DiscoveredProject, FileChange,
    MAX_DIFF_BYTES, MAX_LOG_CHARS, Outcome, PlanStep, ProjectReport, VerifiedCommand, Verification, is_safe_relative_path,
    is_sensitive_path,
};
use serde_json::Value;

use super::{devices::clip, store::valid_ref};

/// Replaces PEM private-key blocks. A cheap net for the one kind of secret that is unmistakable.
pub fn redact(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const END: &str = "-----END ";
    if !text.contains(BEGIN) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(BEGIN) {
        let after = &rest[i..];
        let header_end = after[BEGIN.len()..].find("-----").map_or(after.len(), |e| BEGIN.len() + e + 5);
        let header = &after[..header_end];
        if !header.contains("PRIVATE KEY") {
            out.push_str(&rest[..i + BEGIN.len()]);
            rest = &rest[i + BEGIN.len()..];
            continue;
        }
        out.push_str(&rest[..i]);
        out.push_str("[a private key was removed]");
        rest = match after.find(END) {
            Some(e) => {
                let tail = &after[e + END.len()..];
                tail.find("-----").map_or("", |t| &tail[t + 5..])
            }
            None => "",
        };
    }
    out.push_str(rest);
    out
}

/// The last `max` characters (the interesting end of command output).
pub fn tail(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        text.to_string()
    } else {
        text.chars().skip(n - max).collect()
    }
}

fn opt_clip(v: Option<String>, max: usize) -> Option<String> {
    v.map(|s| clip(&s, max)).filter(|s| !s.is_empty())
}

// ---- diffs --------------------------------------------------------------------------------------

fn split_sections(patch: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut pos = 0;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(pos);
        }
        pos += line.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, s)| &patch[*s..starts.get(i + 1).copied().unwrap_or(patch.len())])
        .collect()
}

fn unprefix(path: &str) -> String {
    let p = path.trim().trim_matches('"');
    p.strip_prefix("a/").or_else(|| p.strip_prefix("b/")).unwrap_or(p).to_string()
}

/// Every path a diff section names: the `diff --git` header, `---`/`+++`, renames and copies.
fn section_paths(sec: &str) -> Vec<String> {
    let mut lines = sec.lines();
    let header = lines.next().unwrap_or("").strip_prefix("diff --git ").unwrap_or("");
    let mut paths = Vec::new();
    let mut best: Option<(String, String)> = None;
    for (i, _) in header.match_indices(" b/") {
        let (l, r) = (&header[..i], &header[i + 1..]);
        if let (Some(a), Some(b)) = (l.trim_matches('"').strip_prefix("a/"), r.trim_matches('"').strip_prefix("b/")) {
            if a == b {
                best = Some((a.to_string(), b.to_string()));
                break;
            }
            best.get_or_insert((a.to_string(), b.to_string()));
        }
    }
    match best {
        Some((a, b)) => {
            paths.push(a);
            paths.push(b);
        }
        // Not the usual shape: treat every word as a candidate path, so nothing can hide in it.
        None => paths.extend(header.split_whitespace().map(|w| w.trim_matches('"').to_string())),
    }
    for line in lines {
        if line.starts_with("@@") {
            break;
        }
        let name = if let Some(r) = line.strip_prefix("--- ").or_else(|| line.strip_prefix("+++ ")) {
            r.split('\t').next().unwrap_or("").trim()
        } else if let Some(r) = ["rename from ", "rename to ", "copy from ", "copy to "].iter().find_map(|p| line.strip_prefix(p)) {
            r.trim()
        } else {
            continue;
        };
        if name != "/dev/null" && !name.is_empty() {
            paths.push(unprefix(name));
        }
    }
    paths.retain(|p| !p.is_empty());
    paths
}

/// Cuts every file section whose path is sensitive or unsafe out of a unified diff and bounds its
/// size. Returns the cleaned patch, the sensitive paths that were left out (so they can be listed
/// as "content hidden"), and whether anything else had to be dropped or cut.
pub fn clean_patch(patch: &str) -> (String, Vec<String>, bool) {
    let mut out = String::new();
    let mut omitted: Vec<String> = Vec::new();
    let mut truncated = false;
    let sections = split_sections(patch);
    if sections.is_empty() && !patch.trim().is_empty() {
        // Not a diff we understand: keep none of it.
        return (out, omitted, true);
    }
    for sec in sections {
        let paths = section_paths(sec);
        if paths.is_empty() || paths.iter().any(|p| !is_safe_relative_path(p)) {
            truncated = true;
            continue;
        }
        let sensitive: Vec<&String> = paths.iter().filter(|p| is_sensitive_path(p)).collect();
        if !sensitive.is_empty() {
            for p in sensitive {
                if !omitted.contains(p) {
                    omitted.push(p.clone());
                }
            }
            continue;
        }
        if out.len() + sec.len() > MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        out.push_str(sec);
    }
    (out, omitted, truncated)
}

// ---- payload pieces --------------------------------------------------------------------------------

pub fn clean_file_change(mut c: FileChange) -> Option<FileChange> {
    if !is_safe_relative_path(&c.path) {
        return None;
    }
    if is_sensitive_path(&c.path) {
        c.redacted = true;
    }
    Some(c)
}

fn clean_paths(paths: Vec<String>, max: usize) -> Vec<String> {
    paths.into_iter().filter(|p| is_safe_relative_path(p)).take(max).collect()
}

/// The coding agent's checklist, bounded and stripped of control characters/private keys.
fn clean_plan(steps: Vec<PlanStep>) -> Vec<PlanStep> {
    steps
        .into_iter()
        .filter_map(|s| {
            let title = clip(&redact(&s.title), 160);
            (!title.is_empty()).then_some(PlanStep { title, status: s.status })
        })
        .take(30)
        .collect()
}

fn clean_check(mut c: CheckResult) -> CheckResult {
    c.command = opt_clip(c.command, 500);
    c.output_tail = c.output_tail.map(|t| tail(&redact(&t), 4_000)).filter(|t| !t.is_empty());
    c
}

fn clean_verification(mut v: Verification) -> Verification {
    v.build = clean_check(v.build);
    v.tests = clean_check(v.tests);
    v.undeclared_changes = clean_paths(v.undeclared_changes, 200);
    v.external_changes = clean_paths(v.external_changes, 200);
    v.notes = v.notes.into_iter().map(|n| clip(&n, 500)).filter(|n| !n.is_empty()).take(20).collect();
    v
}

/// A finished task's outcome made safe, and its diff text separately (the outcome keeps only the
/// metadata: the text is stored on its own and served with the task).
pub fn clean_outcome(mut o: Outcome) -> (Outcome, Option<String>) {
    o.summary = clip(&redact(&o.summary), 4_000);
    o.error = o.error.map(|e| clip(&redact(&e), 2_000)).filter(|e| !e.is_empty());
    o.verification = o.verification.map(clean_verification);
    o.changed_files = o.changed_files.into_iter().filter_map(clean_file_change).take(2_000).collect();
    o.branch = opt_clip(o.branch, 200);
    o.head_before = opt_clip(o.head_before, 100);
    o.head_after = opt_clip(o.head_after, 100);
    let mut patch = None;
    if let Some(d) = o.diff.take() {
        let (clean, hidden, cut) = clean_patch(&d.patch);
        let mut omitted: Vec<String> = clean_paths(d.omitted_paths, 500);
        for h in hidden {
            if !omitted.contains(&h) {
                omitted.push(h);
            }
        }
        omitted.truncate(500);
        if !clean.is_empty() {
            patch = Some(clean);
        }
        o.diff = Some(DiffPayload { patch: String::new(), truncated: d.truncated || cut, omitted_paths: omitted });
    }
    (o, patch)
}

pub fn clean_approval(mut a: Approval) -> Option<Approval> {
    if !valid_ref(&a.id) {
        return None;
    }
    a.title = clip(&a.title, 200);
    a.detail = clip(&redact(&a.detail), 2_000);
    a.command = a.command.map(|c| clip(&redact(&c), 2_000)).filter(|c| !c.is_empty());
    a.paths = clean_paths(a.paths, 50);
    a.form = a.form.and_then(clean_form);
    Some(a)
}

fn clean_value(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => Some(Value::String(clip(&redact(s), 500))),
        Value::Number(n) => Some(Value::Number(n.clone())),
        Value::Bool(b) => Some(Value::Bool(*b)),
        Value::Array(a) => {
            let items: Vec<Value> = a.iter().filter_map(|x| match x {
                Value::String(s) => Some(Value::String(clip(&redact(s), 200))),
                _ => None,
            }).take(20).collect();
            Some(Value::Array(items))
        }
        _ => None,
    }
}

fn clean_form(form: ApprovalForm) -> Option<ApprovalForm> {
    let mut fields: Vec<ApprovalField> = Vec::new();
    for f in form.fields.into_iter().take(20) {
        let key = clip(&redact(&f.key), 64);
        if key.is_empty() {
            continue;
        }
        let label = clip(&redact(&f.label), 200);
        let label = if label.trim().is_empty() { key.clone() } else { label };
        let kind = match f.kind.as_str() {
            "number" | "integer" | "boolean" | "multiselect" => f.kind.clone(),
            _ => "string".to_string(),
        };
        let options: Vec<ApprovalOption> = f
            .options
            .into_iter()
            .take(50)
            .filter_map(|o| {
                let value = clip(&redact(&o.value), 120);
                if value.trim().is_empty() {
                    return None;
                }
                let label = clip(&redact(&o.label), 120);
                let label = if label.trim().is_empty() { value.clone() } else { label };
                Some(ApprovalOption {
                    value,
                    label,
                    description: o.description.map(|d| clip(&redact(&d), 300)).filter(|d| !d.trim().is_empty()),
                })
            })
            .collect();
        let multiple = f.multiple || kind == "multiselect";
        fields.push(ApprovalField {
            key,
            label,
            description: f.description.map(|d| clip(&redact(&d), 500)).filter(|d| !d.trim().is_empty()),
            kind,
            options,
            multiple,
            custom: f.custom,
            required: f.required,
            default: f.default.as_ref().and_then(clean_value),
        });
    }
    if fields.is_empty() { None } else { Some(ApprovalForm { fields }) }
}

fn clean_command(mut c: VerifiedCommand) -> VerifiedCommand {
    c.label = clip(&c.label, 60);
    c.command = clip(&c.command, 300);
    c
}

pub fn clean_project(mut p: ProjectReport) -> Option<ProjectReport> {
    if !valid_ref(&p.id) {
        return None;
    }
    p.name = clip(&p.name, 120);
    if p.name.is_empty() {
        p.name = "Project".into();
    }
    p.display_path = clip(&p.display_path, 300);
    p.description = clip(&p.description, 1_000);
    p.language = opt_clip(p.language, 60);
    p.framework = opt_clip(p.framework, 60);
    p.freshness_note = opt_clip(p.freshness_note, 300);
    p.entry_points = clean_paths(p.entry_points, 30);
    p.build_commands = p.build_commands.into_iter().map(clean_command).take(10).collect();
    p.test_commands = p.test_commands.into_iter().map(clean_command).take(10).collect();
    p.summary = p.summary.map(|s| clip(&redact(&s), 8_000)).filter(|s| !s.is_empty());
    if let Some(g) = &mut p.git {
        g.remote = opt_clip(g.remote.take(), 300);
        g.root_commits = g.root_commits.iter().take(4).map(|c| clip(c, 64)).collect();
        g.branch = opt_clip(g.branch.take(), 200);
        g.head = opt_clip(g.head.take(), 100);
    }
    Some(p)
}

pub fn clean_candidate(mut c: DiscoveredProject) -> Option<DiscoveredProject> {
    if !valid_ref(&c.candidate_id) {
        return None;
    }
    c.name = clip(&c.name, 120);
    c.display_path = clip(&c.display_path, 300);
    c.remote = opt_clip(c.remote, 300);
    c.language = opt_clip(c.language, 60);
    c.matches_project = c.matches_project.filter(|m| valid_ref(m));
    Some(c)
}

/// An event made safe to store and show, plus a finished task's diff text. `Err` is why the
/// event is refused outright.
pub fn clean_event(event: AgentEvent) -> Result<(AgentEvent, Option<String>), String> {
    use AgentEvent as E;
    let ok = |e: AgentEvent| Ok((e, None));
    match event {
        E::TaskAccepted { task_id, branch, head, dirty_files, engine } => ok(E::TaskAccepted {
            task_id,
            branch: opt_clip(branch, 200),
            head: opt_clip(head, 100),
            dirty_files,
            engine: clip(&engine, 60),
        }),
        E::TaskState { task_id, state, message } => ok(E::TaskState { task_id, state, message: opt_clip(message, 500) }),
        E::Activity { task_id, label, tool, detail, plan } => ok(E::Activity {
            task_id,
            label: clip(&label, 200),
            tool: opt_clip(tool, 40),
            detail: opt_clip(detail, 500),
            plan: plan.map(clean_plan),
        }),
        E::Log { task_id, stream, text } => ok(E::Log { task_id, stream, text: clip(&redact(&text), MAX_LOG_CHARS) }),
        E::FileChanged { task_id, change } => match clean_file_change(change) {
            Some(change) => ok(E::FileChanged { task_id, change }),
            None => Err("a file path was not a safe relative path".into()),
        },
        E::ApprovalRequested { task_id, approval } => match clean_approval(approval) {
            Some(approval) => ok(E::ApprovalRequested { task_id, approval }),
            None => Err("an approval had an invalid id".into()),
        },
        E::ApprovalResolved { task_id, approval_id, decision } => {
            if valid_ref(&approval_id) {
                ok(E::ApprovalResolved { task_id, approval_id, decision })
            } else {
                Err("an approval had an invalid id".into())
            }
        }
        E::Progress { .. } => ok(event),
        E::Finished { task_id, outcome } => {
            let (outcome, patch) = clean_outcome(*outcome);
            Ok((E::Finished { task_id, outcome: Box::new(outcome) }, patch))
        }
        E::UserMessage { task_id, text } => ok(E::UserMessage { task_id, text: clip(&redact(&text), MAX_LOG_CHARS) }),
        E::Retry { task_id, attempt, max_attempts, reason, delay_secs } => ok(E::Retry {
            task_id,
            attempt,
            max_attempts,
            reason: clip(&redact(&reason), 500),
            delay_secs,
        }),
        E::ProjectUpdated { project } => match clean_project(*project) {
            Some(p) => ok(E::ProjectUpdated { project: Box::new(p) }),
            None => Err("a project had an invalid id".into()),
        },
        E::ProjectRemoved { project_id } => {
            if valid_ref(&project_id) {
                ok(E::ProjectRemoved { project_id })
            } else {
                Err("a project had an invalid id".into())
            }
        }
        E::DiscoveryResult { candidates } => ok(E::DiscoveryResult {
            candidates: candidates.into_iter().filter_map(clean_candidate).take(200).collect(),
        }),
        E::CommandRejected { command_id, reason } => ok(E::CommandRejected { command_id, reason: clip(&reason, 500) }),
        E::Notice { text } => ok(E::Notice { text: clip(&text, 500) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_sections_are_cut_out_of_a_diff() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-x\n+y\n\
diff --git a/.env b/.env\nindex 1..2\n--- a/.env\n+++ b/.env\n@@ -1 +1 @@\n-KEY=old\n+KEY=new-secret\n\
diff --git a/keys/id_rsa b/keys/id_rsa\nnew file mode 100644\n--- /dev/null\n+++ b/keys/id_rsa\n@@ -0,0 +1 @@\n+-----BEGIN OPENSSH PRIVATE KEY-----\n\
diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-a\n+b\n";
        let (clean, hidden, cut) = clean_patch(patch);
        assert!(clean.contains("src/a.rs") && clean.contains("README.md"));
        assert!(!clean.contains("new-secret") && !clean.contains("PRIVATE KEY") && !clean.contains(".env"));
        assert_eq!(hidden, vec![".env".to_string(), "keys/id_rsa".to_string()]);
        assert!(!cut);
    }

    #[test]
    fn a_rename_into_a_sensitive_name_and_odd_headers_do_not_slip_through() {
        let rename = "diff --git a/config.txt b/prod.env\nsimilarity index 90%\nrename from config.txt\nrename to prod.env\n";
        let (clean, hidden, _) = clean_patch(rename);
        assert!(clean.is_empty());
        assert_eq!(hidden, vec!["prod.env".to_string()]);
        // No a/ b/ prefixes: every word of the header is checked.
        let odd = "diff --git .env .env\n--- .env\n+++ .env\n@@ -1 +1 @@\n-a\n+b\n";
        let (clean, hidden, _) = clean_patch(odd);
        assert!(clean.is_empty());
        assert!(hidden.contains(&".env".to_string()));
        // Unsafe paths and text that is not a diff at all are dropped, and it says so.
        let (clean, _, cut) = clean_patch("diff --git a/../../etc/passwd b/../../etc/passwd\n+x\n");
        assert!(clean.is_empty() && cut);
        let (clean, _, cut) = clean_patch("just some text with API_KEY=abc\n");
        assert!(clean.is_empty() && cut);
    }

    #[test]
    fn a_diff_is_bounded() {
        let one = format!("diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n+{}\n", "x".repeat(MAX_DIFF_BYTES * 2 / 5));
        let patch = format!("{one}{}", one.replace("f.txt", "g.txt")) + &one.replace("f.txt", "h.txt");
        let (clean, _, cut) = clean_patch(&patch);
        assert!(cut && clean.len() <= MAX_DIFF_BYTES && clean.contains("g.txt") && !clean.contains("h.txt"));
    }

    #[test]
    fn private_key_blocks_are_removed_from_text() {
        let text = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nafter -----BEGIN CERTIFICATE----- stays";
        let r = redact(text);
        assert!(r.contains("before") && r.contains("after") && r.contains("CERTIFICATE"));
        assert!(!r.contains("MIIabc") && r.contains("a private key was removed"));
        assert_eq!(redact("plain"), "plain");
    }
}
