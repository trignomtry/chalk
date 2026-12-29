//! `glob` and `grep`, on the same libraries ripgrep is built from: fast, and `.gitignore` decides
//! what is noise.

use super::super::Inner;
use super::super::util::truncate_chars;
use super::files::{self, display, searchable};
use super::{Outcome, Tool, bool_arg, define, limited, num_arg, path_arg, str_arg};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use regex::bytes::RegexBuilder;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 1_000;
const MAX_LINE: usize = 500;
const TIME_LIMIT: Duration = Duration::from_secs(30);

pub(super) fn glob_definition() -> Value {
    define(
        "glob",
        "Find files by name (examples: \"**/*.ts\", \"src/**/*.tsx\"). Returns paths, the most recently changed first. Files ignored by .gitignore are left out.",
        json!({
            "pattern": { "type": "string", "description": "Glob pattern to match file paths against" },
            "path": { "type": "string", "description": "Directory to search (default: the working directory)" },
            "hidden": { "type": "boolean", "description": "Include hidden files and directories (default false)" },
            "limit": { "type": "integer", "description": "Maximum number of files to return (default 100)" }
        }),
        &["pattern"],
    )
}

pub(super) fn grep_definition() -> Value {
    define(
        "grep",
        "Search file contents with a regular expression (ripgrep syntax) or literal text. Use it to locate code, symbols or text, and narrow it with `path` or `include`. Returns matching lines with paths and line numbers. Files ignored by .gitignore are left out unless `path` names them.",
        json!({
            "pattern": { "type": "string", "description": "Regular expression or literal text to look for in single lines" },
            "path": { "type": "string", "description": "File or directory to search (default: the working directory)" },
            "include": { "type": "string", "description": "Only search files matching this glob (for example \"*.js\" or \"*.{ts,tsx}\")" },
            "literal": { "type": "boolean", "description": "Take `pattern` as exact text instead of a regular expression (default false)" },
            "caseSensitive": { "type": "boolean", "description": "Match upper and lower case exactly (default true)" },
            "limit": { "type": "integer", "description": "Maximum number of matching lines to return (default 100)" }
        }),
        &["pattern"],
    )
}

fn limit(args: &Value) -> usize {
    num_arg(args, &["limit"]).map(|n| n as usize).unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// Every file below `base` that isn't ignored and matches `pattern`.
fn walk(base: &Path, pattern: Option<&str>, hidden: bool, until: Instant) -> Result<(Vec<PathBuf>, bool), String> {
    let mut overrides = OverrideBuilder::new(base);
    if let Some(p) = pattern {
        let p = p.trim().trim_start_matches("./");
        overrides.add(p).map_err(|e| format!("Invalid glob pattern: {e}"))?;
    }
    for skip in ["!**/.git/**", "!**/.chalk-worktrees/**"] {
        overrides.add(skip).map_err(|e| e.to_string())?;
    }
    let overrides = overrides.build().map_err(|e| format!("Invalid glob pattern: {e}"))?;
    let mut builder = WalkBuilder::new(base);
    builder.hidden(!hidden).require_git(false).overrides(overrides);
    builder.filter_entry(|e| !(e.depth() > 0 && matches!(e.file_name().to_str(), Some(".git" | crate::worktree::DIR))));
    let mut out = Vec::new();
    for entry in builder.build() {
        if Instant::now() > until {
            return Ok((out, true));
        }
        let Ok(entry) = entry else { continue };
        if entry.file_type().is_some_and(|t| t.is_file()) {
            out.push(entry.into_path());
        }
    }
    Ok((out, false))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|_| "The search stopped unexpectedly.".to_string())
}

/// Models sometimes put the folder into the pattern (`/project/src/**/*.rs`).
fn split_absolute(pattern: &str) -> Option<(String, String)> {
    if !(pattern.starts_with('/') || pattern.starts_with("~/")) {
        return None;
    }
    let parts: Vec<&str> = pattern.split('/').collect();
    let fixed = parts.iter().take(parts.len() - 1).take_while(|p| !p.contains(['*', '?', '[', '{'])).count();
    let base = parts[..fixed].join("/");
    Some((if base.is_empty() { "/".into() } else { base }, parts[fixed..].join("/")))
}

pub(super) async fn glob(inner: &Arc<Inner>, args: &Value) -> Tool {
    let mut pattern = str_arg(args, &["pattern", "glob"]).map(str::trim).filter(|p| !p.is_empty()).ok_or("glob needs a `pattern`.")?.to_string();
    let mut base = path_arg(args).unwrap_or(".").to_string();
    if let Some((dir, rest)) = split_absolute(&pattern) {
        (base, pattern) = (dir, rest);
    }
    let target = files::open(inner, &base).await?;
    if !target.absolute.is_dir() {
        return Err(format!("{} is not a directory.", target.shown));
    }
    let limit = limit(args);
    let hidden = bool_arg(args, &["hidden"]).unwrap_or(false) || pattern.split('/').any(|p| p.starts_with('.') && p.len() > 1);
    let dir = target.absolute.clone();
    let wanted = pattern.clone();
    let (mut found, partial) = blocking(move || -> Result<_, String> {
        let (files, partial) = walk(&dir, Some(&wanted), hidden, Instant::now() + TIME_LIMIT)?;
        let mut dated: Vec<_> = files.into_iter().map(|p| (std::cmp::Reverse(std::fs::metadata(&p).and_then(|m| m.modified()).ok()), p)).collect();
        dated.sort();
        Ok((dated.into_iter().map(|(_, p)| p).collect::<Vec<_>>(), partial))
    })
    .await??;
    let total = found.len();
    if total == 0 {
        return Ok(Outcome::ok(format!("No files found matching {pattern} in {}.", target.shown)));
    }
    found.truncate(limit);
    let mut out = found.iter().map(|p| display(inner, p)).collect::<Vec<_>>().join("\n");
    if total > found.len() {
        out.push_str(&format!("\n\n(Showing {} of {total} files. Use a more specific path or pattern.)", found.len()));
    }
    if partial {
        out.push_str("\n\n(The search ran out of time, so files may be missing. Search a smaller folder.)");
    }
    Ok(Outcome::ok(out).detail(format!("Found {total} file{}", if total == 1 { "" } else { "s" })))
}

struct Hit {
    line: usize,
    text: String,
}

pub(super) async fn grep(inner: &Arc<Inner>, args: &Value) -> Tool {
    let pattern = args.get("pattern").and_then(Value::as_str).filter(|p| !p.is_empty()).ok_or("grep needs a `pattern`.")?.to_string();
    let insensitive = !bool_arg(args, &["caseSensitive", "case_sensitive"]).unwrap_or(true);
    let literal = bool_arg(args, &["literal"]).unwrap_or(false);
    let compile = |p: &str| RegexBuilder::new(p).case_insensitive(insensitive).size_limit(20 * 1024 * 1024).build();
    let mut note = String::new();
    let regex = if literal {
        compile(&regex::escape(&pattern))
    } else {
        compile(&pattern).or_else(|e| {
            // `foo(` is almost always meant as text.
            note = format!("(The pattern is not a valid regular expression, so it was searched as exact text: {})\n", e.to_string().lines().last().unwrap_or("").trim());
            compile(&regex::escape(&pattern))
        })
    }
    .map_err(|e| format!("The pattern can't be searched for: {e}"))?;
    let target = files::open(inner, path_arg(args).unwrap_or(".")).await?;
    let base = target.absolute.clone();
    if !base.exists() {
        return Err(format!("{} does not exist.", target.shown));
    }
    let include = str_arg(args, &["include", "glob"]).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let limit = limit(args);

    let state = inner.clone();
    let single = base.is_file();
    let (mut found, skipped, partial) = blocking(move || -> Result<_, String> {
        let until = Instant::now() + TIME_LIMIT;
        // A file named outright was already asked about, if that was needed.
        let (mut files, mut partial) = if single { (vec![base], false) } else { walk(&base, include.as_deref(), true, until)? };
        let mut skipped = Vec::new();
        if !single {
            files.retain(|p| {
                let ok = searchable(&state, p);
                if !ok {
                    skipped.push(display(&state, p));
                }
                ok
            });
        }
        let next = AtomicUsize::new(0);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 8);
        let mut found: Vec<(usize, usize, Vec<Hit>)> = std::thread::scope(|s| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    s.spawn(|| {
                        let mut mine = Vec::new();
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(path) = files.get(i).filter(|_| Instant::now() <= until) else { return mine };
                            let (count, hits) = search_file(path, &regex, limit);
                            if count > 0 {
                                mine.push((i, count, hits));
                            }
                        }
                    })
                })
                .collect();
            workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
        });
        partial |= Instant::now() > until;
        found.sort_by_key(|(i, ..)| *i);
        let found: Vec<(PathBuf, usize, Vec<Hit>)> = found.into_iter().map(|(i, n, h)| (files[i].clone(), n, h)).collect();
        Ok((found, skipped, partial))
    })
    .await??;
    found.sort_by(|a, b| a.0.cmp(&b.0));

    let total: usize = found.iter().map(|(_, n, _)| n).sum();
    let mut out = note;
    if total == 0 {
        out.push_str(&format!("No matches found in {}.", target.shown));
        if !insensitive {
            out.push_str(" The search was case-sensitive.");
        }
    } else {
        let many = |n: usize| if n == 1 { "" } else { "es" };
        out.push_str(&format!("Found {total} match{} in {} file{}", many(total), found.len(), if found.len() == 1 { "" } else { "s" }));
        out.push_str(&if total > limit { format!(" (showing the first {limit}; narrow the search with path or include)\n") } else { "\n".to_string() });
        let mut left = limit;
        for (path, count, hits) in &found {
            if left == 0 {
                break;
            }
            out.push_str(&format!("\n{}:\n", display(inner, path)));
            for h in hits.iter().take(left) {
                out.push_str(&format!("  {}: {}\n", h.line, h.text));
            }
            left = left.saturating_sub((*count).min(hits.len()));
        }
    }
    if partial {
        out.push_str("\n(The search ran out of time, so matches may be missing. Search a smaller folder.)");
    }
    if !skipped.is_empty() {
        skipped_note(&mut out, &skipped);
    }
    let detail = format!("{total} match{}", if total == 1 { "" } else { "es" });
    Ok(Outcome::ok(limited(inner, "grep", out)).detail(detail))
}

fn skipped_note(out: &mut String, skipped: &[String]) {
    let shown: Vec<&str> = skipped.iter().take(5).map(String::as_str).collect();
    out.push_str(&format!("\n(Not searched, because they may hold secrets: {}{})", shown.join(", "), if skipped.len() > 5 { ", …" } else { "" }));
}

fn search_file(path: &Path, regex: &regex::bytes::Regex, limit: usize) -> (usize, Vec<Hit>) {
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 50 * 1024 * 1024 {
        return (0, Vec::new());
    }
    let Ok(bytes) = std::fs::read(path) else { return (0, Vec::new()) };
    if bytes.iter().take(8_192).any(|b| *b == 0) {
        return (0, Vec::new());
    }
    let mut count = 0;
    let mut hits = Vec::new();
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        let Some(m) = regex.find(line) else { continue };
        count += 1;
        if hits.len() < limit {
            // A minified line is shown around its first match.
            let from = if line.len() > MAX_LINE { m.start().saturating_sub(MAX_LINE / 4) } else { 0 };
            let text = String::from_utf8_lossy(&line[from..(from + MAX_LINE * 2).min(line.len())]);
            let text = truncate_chars(text.trim_end(), MAX_LINE);
            hits.push(Hit { line: i + 1, text: if from > 0 { format!("…{text}") } else { text } });
        }
    }
    (count, hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_patterns_are_split_into_folder_and_pattern() {
        assert_eq!(split_absolute("/a/b/**/*.rs"), Some(("/a/b".into(), "**/*.rs".into())));
        assert_eq!(split_absolute("/a/b/c.rs"), Some(("/a/b".into(), "c.rs".into())));
        assert_eq!(split_absolute("src/*.rs"), None);
    }

    #[test]
    fn walking_honours_gitignore_and_patterns() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for f in ["src/a.rs", "src/deep/b.rs", "target/c.rs", ".hidden/d.rs", ".git/e.rs", "top.rs"] {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::write(root.join(f), "x").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        let names = |pattern: &str, hidden: bool| {
            let (files, _) = walk(root, Some(pattern), hidden, Instant::now() + TIME_LIMIT).unwrap();
            let mut v: Vec<String> = files.iter().map(|p| p.strip_prefix(root).unwrap().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        assert_eq!(names("**/*.rs", false), ["src/a.rs", "src/deep/b.rs", "top.rs"]);
        assert_eq!(names("*.rs", true), [".hidden/d.rs", "src/a.rs", "src/deep/b.rs", "top.rs"]);
        assert_eq!(names("src/*.rs", false), ["src/a.rs"]);
    }
}
