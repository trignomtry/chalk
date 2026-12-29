//! `patch`: several files in one call. All of it is applied, or nothing.

use super::super::Inner;
use super::super::util::truncate_chars;
use super::edit::{closest, plain};
use super::files::{self, TextFile};
use super::{Outcome, Tool, ToolScope, define, str_arg};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

pub(super) fn definition() -> Value {
    define(
        "patch",
        "Change several files at once. Either the whole patch is applied or none of it. The format:\n\n*** Begin Patch\n*** Add File: hello.txt\n+Hello world\n*** Update File: src/app.py\n*** Move to: src/main.py\n@@ def greet():\n-print(\"Hi\")\n+print(\"Hello, world!\")\n*** Delete File: obsolete.txt\n*** End Patch\n\n- Every operation starts with an Add, Update or Delete header. `*** Move to:` is optional.\n- In an added file every line starts with `+`.\n- In an update, `@@` starts a hunk and may name a line above the change (a function or class) to find the place. Lines start with a space (unchanged), `-` (removed) or `+` (added). Give about 3 unchanged lines around each change.",
        json!({ "patchText": { "type": "string", "description": "The whole patch, from *** Begin Patch to *** End Patch" } }),
        &["patchText"],
    )
}

#[derive(Debug, PartialEq)]
struct Hunk {
    /// A line above the change, from `@@ …`.
    anchor: Option<String>,
    old: Vec<String>,
    new: Vec<String>,
    at_end: bool,
}

#[derive(Debug, PartialEq)]
enum Op {
    Add { path: String, content: String },
    Delete { path: String },
    Update { path: String, move_to: Option<String>, hunks: Vec<Hunk> },
}

fn text(args: &Value) -> Option<&str> {
    str_arg(args, &["patchText", "patch_text", "patch", "input"])
}

/// The files a patch names, for the activity line and the permission check.
pub(super) fn files(args: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for op in text(args).and_then(|t| parse(t).ok()).unwrap_or_default() {
        let paths = match op {
            Op::Add { path, .. } | Op::Delete { path } => vec![path],
            Op::Update { path, move_to, .. } => std::iter::once(path).chain(move_to).collect(),
        };
        for p in paths {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

pub(super) async fn run(inner: &Arc<Inner>, args: &Value, scope: ToolScope) -> Tool {
    let ops = parse(text(args).ok_or("patch needs `patchText`.")?)?;
    let names = files(args);
    let targets = files::open_for_change(inner, &names, scope).await?;
    let place = |name: &str| -> PathBuf { names.iter().position(|n| n == name).map(|i| targets[i].absolute.clone()).unwrap_or_default() };

    // Work everything out first; the disk is touched only when every hunk has found its place.
    let mut staged: BTreeMap<PathBuf, (String, Option<(TextFile, String)>)> = BTreeMap::new();
    let mut report = Vec::new();
    for op in &ops {
        match op {
            Op::Add { path, content } => {
                let abs = place(path);
                let exists = match staged.get(&abs) {
                    Some((_, after)) => after.is_some(),
                    None => abs.exists(),
                };
                if exists {
                    return Err(format!("Nothing was changed: {path} already exists. Use `*** Update File:` to change it."));
                }
                staged.insert(abs, (path.clone(), Some((TextFile::empty(), content.clone()))));
                report.push(format!("A {path}"));
            }
            Op::Delete { path } => {
                let abs = place(path);
                if !abs.is_file() {
                    return Err(format!("Nothing was changed: {path} does not exist or is not a file."));
                }
                staged.insert(abs, (path.clone(), None));
                report.push(format!("D {path}"));
            }
            Op::Update { path, move_to, hunks } => {
                let abs = place(path);
                let (file, before) = match staged.remove(&abs) {
                    Some((_, Some((file, text)))) => (file, text),
                    Some((_, None)) => return Err(format!("Nothing was changed: the patch both deletes and updates {path}.")),
                    None => {
                        let file = TextFile::read(&abs, path).map_err(|e| format!("Nothing was changed. {e}"))?;
                        let text = file.text.clone();
                        (file, text)
                    }
                };
                let after = apply(&before, hunks).map_err(|e| format!("Nothing was changed. {path}: {e}"))?;
                if let Some(to) = move_to.as_ref().filter(|to| *to != path) {
                    let dest = place(to);
                    if dest.exists() {
                        return Err(format!("Nothing was changed: {to} already exists."));
                    }
                    staged.insert(abs, (path.clone(), None));
                    staged.insert(dest, (to.clone(), Some((file, after))));
                    report.push(format!("R {path} -> {to}"));
                } else {
                    staged.insert(abs, (path.clone(), Some((file, after))));
                    report.push(format!("M {path}"));
                }
            }
        }
    }
    let mut edited = Vec::new();
    for (abs, (name, after)) in staged {
        let result = match after {
            Some((file, text)) => file.write(&abs, &name, &text),
            None => std::fs::remove_file(&abs).map_err(|e| format!("Could not delete {name}: {e}")),
        };
        if let Err(e) = result {
            let done = if edited.is_empty() { "nothing".to_string() } else { edited.join(", ") };
            return Ok(Outcome::fail(format!("{e}. Changed before that: {done}.")).edited(edited));
        }
        files::mark_seen(inner, &abs);
        edited.push(name);
    }
    Ok(Outcome::ok(format!("Applied the patch:\n{}", report.join("\n"))).detail(format!("Edited {}", edited.join(", "))).edited(edited))
}

fn parse(text: &str) -> Result<Vec<Op>, String> {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut ops: Vec<Op> = Vec::new();
    let mut i = 0;
    let header = |l: &str| l.starts_with("*** ") && l != "*** End of File";
    while i < lines.len() {
        let line = lines[i].trim();
        i += 1;
        if let Some(path) = line.strip_prefix("*** Add File:") {
            let mut content = String::new();
            while i < lines.len() && !header(lines[i]) {
                content.push_str(lines[i].strip_prefix('+').unwrap_or(lines[i]));
                content.push('\n');
                i += 1;
            }
            ops.push(Op::Add { path: path.trim().into(), content });
        } else if let Some(path) = line.strip_prefix("*** Delete File:") {
            ops.push(Op::Delete { path: path.trim().into() });
        } else if let Some(path) = line.strip_prefix("*** Update File:") {
            let mut move_to = None;
            let mut hunks: Vec<Hunk> = Vec::new();
            while i < lines.len() {
                let l = lines[i];
                if let Some(to) = l.strip_prefix("*** Move to:") {
                    move_to = Some(to.trim().to_string());
                } else if header(l) {
                    break;
                } else if l == "*** End of File" {
                    if let Some(h) = hunks.last_mut() {
                        h.at_end = true;
                    }
                } else if let Some(rest) = l.strip_prefix("@@") {
                    hunks.push(Hunk { anchor: anchor(rest), old: vec![], new: vec![], at_end: false });
                } else {
                    if hunks.is_empty() {
                        hunks.push(Hunk { anchor: None, old: vec![], new: vec![], at_end: false });
                    }
                    let Some(h) = hunks.last_mut() else { continue };
                    match l.chars().next() {
                        Some('-') => h.old.push(l[1..].into()),
                        Some('+') => h.new.push(l[1..].into()),
                        Some(' ') => {
                            h.old.push(l[1..].into());
                            h.new.push(l[1..].into());
                        }
                        None => {
                            h.old.push(String::new());
                            h.new.push(String::new());
                        }
                        Some(_) => return Err(format!("This patch line starts with neither a space, `-` nor `+`: {}", truncate_chars(l, 120))),
                    }
                }
                i += 1;
            }
            hunks.retain(|h| !h.old.is_empty() || !h.new.is_empty());
            if hunks.is_empty() && move_to.is_none() {
                return Err(format!("The update of {} contains no changes.", path.trim()));
            }
            ops.push(Op::Update { path: path.trim().into(), move_to, hunks });
        } else if !(line.is_empty() || line == "*** Begin Patch" || line == "*** End Patch") {
            return Err(format!(
                "Expected `*** Add File:`, `*** Update File:` or `*** Delete File:`, but found: {}",
                truncate_chars(line, 120)
            ));
        }
    }
    if ops.is_empty() {
        return Err("The patch names no files.".into());
    }
    if ops.iter().any(|op| matches!(op, Op::Add { path, .. } | Op::Delete { path } | Op::Update { path, .. } if path.is_empty())) {
        return Err("A patch header has no file name.".into());
    }
    Ok(ops)
}

/// The text after `@@`. Line numbers of a unified diff (`@@ -1,3 +1,4 @@ fn x`) say nothing reliable.
fn anchor(rest: &str) -> Option<String> {
    let rest = rest.trim();
    let rest = if rest.starts_with('-') { rest.split_once("@@").map(|(_, r)| r).unwrap_or("") } else { rest.trim_end_matches("@@") };
    let rest = rest.trim();
    (!rest.is_empty()).then(|| rest.to_string())
}

fn apply(text: &str, hunks: &[Hunk]) -> Result<String, String> {
    let ends_with_newline = text.ends_with('\n') || text.is_empty();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut cursor = 0;
    for h in hunks {
        if let Some(a) = &h.anchor
            && let Some(at) = find(&lines, std::slice::from_ref(a), cursor, false)
            // The anchor may itself be the first line of the hunk.
            && h.old.first().is_none_or(|first| first.trim() != a.trim())
        {
            cursor = at + 1;
        }
        if h.old.is_empty() {
            // Pure insertion: after the anchor when there is one, else at the end.
            let at = if h.anchor.is_some() && !h.at_end { cursor } else { lines.len() };
            lines.splice(at..at, h.new.iter().cloned());
            cursor = at + h.new.len();
            continue;
        }
        let mut old = h.old.as_slice();
        let mut new = h.new.as_slice();
        let mut at = find(&lines, old, cursor, h.at_end).or_else(|| find(&lines, old, 0, h.at_end));
        // A blank line at the end of a hunk is often only the gap before the next one.
        if at.is_none() && old.last().is_some_and(String::is_empty) && new.last().is_some_and(String::is_empty) {
            old = &old[..old.len() - 1];
            new = &new[..new.len() - 1];
            at = (!old.is_empty()).then(|| find(&lines, old, 0, h.at_end)).flatten();
        }
        let Some(at) = at else {
            let near = closest(&lines.join("\n"), &old.join("\n")).map(|n| format!(" The closest lines in the file are:\n{n}")).unwrap_or_default();
            return Err(format!("these lines were not found:\n{}\n{near}", truncate_chars(&old.join("\n"), 600)));
        };
        lines.splice(at..at + old.len(), new.iter().cloned());
        cursor = at + new.len();
    }
    let mut out = lines.join("\n");
    if ends_with_newline && !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Find consecutive lines at or after `from`: exactly, then ignoring trailing spaces, then ignoring
/// indentation and typographic differences.
fn find(lines: &[String], wanted: &[String], from: usize, at_end: bool) -> Option<usize> {
    if wanted.is_empty() || wanted.len() > lines.len() {
        return None;
    }
    let last = lines.len() - wanted.len();
    let loose = |s: &str| s.trim().chars().map(plain).collect::<String>();
    let tests: [&dyn Fn(&str, &str) -> bool; 3] = [&|a, b| a == b, &|a, b| a.trim_end() == b.trim_end(), &|a, b| loose(a) == loose(b)];
    for same in tests {
        let fits = |start: usize| lines[start..start + wanted.len()].iter().zip(wanted).all(|(a, b)| same(a, b));
        if at_end && last >= from && fits(last) {
            return Some(last);
        }
        if let Some(at) = (from..=last).find(|s| fits(*s)) {
            return Some(at);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(text: &str, patch: &str) -> Result<String, String> {
        match parse(&format!("*** Begin Patch\n*** Update File: f\n{patch}\n*** End Patch"))?.remove(0) {
            Op::Update { hunks, .. } => apply(text, &hunks),
            _ => unreachable!(),
        }
    }

    #[test]
    fn hunks_find_their_place() {
        assert_eq!(update("a\nb\nc\n", "@@\n a\n-b\n+B\n c").unwrap(), "a\nB\nc\n");
        // The anchor picks the second of two equal lines.
        assert_eq!(update("fn a\n x\nfn b\n x\n", "@@ fn b\n- x\n+ y").unwrap(), "fn a\n x\nfn b\n y\n");
        assert_eq!(update("a\n", "@@\n+b").unwrap(), "a\nb\n");
        assert_eq!(update("a\nb  \n", "@@ -1,2 +1,2 @@\n a\n-b\n+c").unwrap(), "a\nc\n");
        assert_eq!(update("x", "@@\n-x\n+y").unwrap(), "y", "no newline is added to a file without one");
        let e = update("let total = sum(x);\n", "@@\n-let total = add(x);\n+z").unwrap_err();
        assert!(e.contains("not found") && e.contains("1: let total = sum(x);"), "{e}");
    }

    #[test]
    fn a_patch_names_its_files() {
        let p = "*** Begin Patch\n*** Add File: a.txt\n+hi\n+\n*** Update File: b.txt\n*** Move to: c.txt\n@@\n-x\n+y\n*** Delete File: d.txt\n*** End Patch";
        assert_eq!(files(&json!({ "patchText": p })), ["a.txt", "b.txt", "c.txt", "d.txt"]);
        assert_eq!(parse(p).unwrap()[0], Op::Add { path: "a.txt".into(), content: "hi\n\n".into() });
        assert!(parse("hello").is_err());
    }
}
