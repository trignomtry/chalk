//! `edit` and `write`.

use super::super::Inner;
use super::files::{self, TextFile};
use super::{Outcome, Tool, ToolScope, bool_arg, define, path_arg, str_arg};
use serde_json::{Value, json};
use std::ops::Range;
use std::sync::Arc;

pub(super) fn edit_definition() -> Value {
    define(
        "edit",
        "Replace text in a file.\n\n- `oldString` must match the file's text, including indentation, and must be different from `newString`. Leave out the `<line>: ` prefix that read adds.\n- It must occur exactly once: include enough surrounding lines to make it unique, or set `replaceAll` to change every occurrence.\n- Several edits to different places can be made in parallel calls.",
        json!({
            "path": { "type": "string", "description": "File to edit" },
            "oldString": { "type": "string", "description": "The text to replace" },
            "newString": { "type": "string", "description": "The text to put in its place" },
            "replaceAll": { "type": "boolean", "description": "Replace every occurrence of oldString (default false)" }
        }),
        &["path", "oldString", "newString"],
    )
}

pub(super) fn write_definition() -> Value {
    define(
        "write",
        "Create a file, or replace a file's whole content. Missing folders are created. For changes to part of an existing file, use edit instead.",
        json!({
            "path": { "type": "string", "description": "File to write" },
            "content": { "type": "string", "description": "The complete content of the file" }
        }),
        &["path", "content"],
    )
}

pub(super) async fn write(inner: &Arc<Inner>, args: &Value, scope: ToolScope) -> Tool {
    let requested = path_arg(args).ok_or("write needs a `path`.")?;
    let content = args.get("content").and_then(Value::as_str).ok_or("write needs `content` (a string).")?;
    let target = files::open_for_change(inner, &[requested.to_string()], scope).await?.remove(0);
    let path = &target.absolute;
    if path.is_dir() {
        return Err(format!("{} is a directory.", target.shown));
    }
    let existed = path.exists();
    if existed && files::changed_since_seen(inner, path) {
        return Err(format!(
            "{} changed on disk since you last read it, and it was not you who changed it. Read it again, so the other changes are not lost, and then write it.",
            target.shown
        ));
    }
    // Keep the line endings and byte-order mark the file already has.
    let style = if existed { TextFile::read(path, &target.shown).unwrap_or_else(|_| TextFile::empty()) } else { TextFile::empty() };
    style.write(path, &target.shown, content)?;
    files::mark_seen(inner, path);
    let verb = if existed { "Wrote" } else { "Created" };
    Ok(Outcome::ok(format!("{verb} {} ({} lines).", target.shown, content.lines().count())).edited(vec![target.shown]))
}

pub(super) async fn edit(inner: &Arc<Inner>, args: &Value, scope: ToolScope) -> Tool {
    let requested = path_arg(args).ok_or("edit needs a `path`.")?;
    let old = str_arg(args, &["oldString", "old_string", "oldText", "old"]).ok_or("edit needs `oldString`.")?;
    let new = str_arg(args, &["newString", "new_string", "newText", "new"]).ok_or("edit needs `newString`.")?;
    let all = bool_arg(args, &["replaceAll", "replace_all"]).unwrap_or(false);
    let target = files::open_for_change(inner, &[requested.to_string()], scope).await?.remove(0);
    let path = &target.absolute;
    if path.is_dir() {
        return Err(format!("{} is a directory.", target.shown));
    }
    if old.is_empty() {
        if path.exists() {
            return Err("oldString is empty. Give the text to replace, or use write to replace the whole file.".into());
        }
        TextFile::empty().write(path, &target.shown, new)?;
        files::mark_seen(inner, path);
        return Ok(Outcome::ok(format!("Created {}.", target.shown)).edited(vec![target.shown]));
    }
    let foreign = files::changed_since_seen(inner, path);
    let file = TextFile::read(path, &target.shown)?;
    let (text, count) = replace(&file.text, old, new, all).map_err(|e| format!("{}: {e}", target.shown))?;
    file.write(path, &target.shown, &text)?;
    // A file someone else changed too is only partly known; the next write has to read it first.
    if !foreign {
        files::mark_seen(inner, path);
    }
    let mut message = format!("Edited {} ({count} replacement{}).", target.shown, if count == 1 { "" } else { "s" });
    if foreign {
        message.push_str(" Note: the file had also been changed by someone else since you last read it. Read it again before relying on other parts of it.");
    }
    Ok(Outcome::ok(message).detail(format!("Edited {}", target.shown)).edited(vec![target.shown]))
}

/// Replace `old` with `new`. Exact text first; then the same text with typographic characters
/// (quotes, dashes, spaces) written differently; then whole lines that differ only in trailing
/// spaces; then a block that is indented further or less as a whole, with the new text moved the same
/// way. Never a looser match than that: a wrong place is worse than a second try.
pub(super) fn replace(text: &str, old: &str, new: &str, all: bool) -> Result<(String, usize), String> {
    let (old, new) = (old.replace("\r\n", "\n"), new.replace("\r\n", "\n"));
    if old == new {
        return Err("oldString and newString are the same, so there is nothing to change.".into());
    }
    let mut pairs = vec![(old.clone(), new.clone())];
    if let Some(stripped) = strip_line_numbers(&old) {
        pairs.push((stripped, strip_line_numbers(&new).unwrap_or_else(|| new.clone())));
    }
    for (old, new) in &pairs {
        for find in [exact, typographic, trailing_space, shifted] {
            let mut found: Vec<(Range<usize>, String)> = Vec::new();
            for m in find(text, old) {
                // New text that can't be moved the same way would come out crooked.
                if let Some(new) = m.shift.apply(new) {
                    found.push((m.range, new));
                }
            }
            if found.is_empty() {
                continue;
            }
            if found.len() > 1 && !all {
                let lines: Vec<String> = found.iter().take(8).map(|(r, _)| (text[..r.start].matches('\n').count() + 1).to_string()).collect();
                return Err(format!(
                    "oldString occurs {} times (at lines {}). Include more surrounding text to make it unique, or set replaceAll to change all of them.",
                    found.len(),
                    lines.join(", ")
                ));
            }
            let mut out = String::with_capacity(text.len() + new.len());
            let mut at = 0;
            for (r, new) in &found {
                out.push_str(&text[at..r.start]);
                out.push_str(new);
                at = r.end;
            }
            out.push_str(&text[at..]);
            return Ok((out, found.len()));
        }
    }
    let mut message = String::from("oldString was not found in the file.");
    if new.trim().len() > 10 && text.contains(new.trim()) {
        message.push_str(" newString is already in the file, so this edit may have been made before.");
    } else if let Some(near) = closest(text, &old) {
        message.push_str(&format!(" The closest lines in the file are:\n{near}"));
    } else {
        message.push_str(" Read the file again and copy the text exactly.");
    }
    Err(message)
}

/// How a block in the file is indented compared to the text that was given for it.
#[derive(Clone, PartialEq)]
enum Shift {
    None,
    Deeper(String),
    Shallower(String),
}

impl Shift {
    fn apply(&self, new: &str) -> Option<String> {
        let blank = |l: &str| l.trim().is_empty();
        match self {
            Shift::None => Some(new.to_string()),
            Shift::Deeper(by) => Some(new.split('\n').map(|l| if blank(l) { l.to_string() } else { format!("{by}{l}") }).collect::<Vec<_>>().join("\n")),
            Shift::Shallower(by) => new.split('\n').map(|l| if blank(l) { Some(l) } else { l.strip_prefix(by.as_str()) }).collect::<Option<Vec<_>>>().map(|l| l.join("\n")),
        }
    }
}

struct Match {
    range: Range<usize>,
    shift: Shift,
}

fn plainly(range: Range<usize>) -> Match {
    Match { range, shift: Shift::None }
}

fn exact(text: &str, old: &str) -> Vec<Match> {
    text.match_indices(old).map(|(i, m)| plainly(i..i + m.len())).collect()
}

/// One plain character for each typographic variant of it.
pub(super) fn plain(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => '\'',
        '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => ' ',
        c => c,
    }
}

fn typographic(text: &str, old: &str) -> Vec<Match> {
    let needle: String = old.chars().map(plain).collect();
    if needle == old && text.is_ascii() {
        return Vec::new();
    }
    let mut flat = String::with_capacity(text.len());
    // For every byte of `flat` that starts a character: where that character is in `text`.
    let mut origin: Vec<usize> = Vec::with_capacity(text.len() + 1);
    for (i, c) in text.char_indices() {
        let p = plain(c);
        origin.extend(std::iter::repeat_n(i, p.len_utf8()));
        flat.push(p);
    }
    origin.push(text.len());
    flat.match_indices(&needle).map(|(i, m)| plainly(origin[i]..origin[i + m.len()])).collect()
}

fn trailing_space(text: &str, old: &str) -> Vec<Match> {
    whole_lines(text, old, |there, wanted| there.iter().zip(wanted).all(|(t, w)| t == w).then_some(Shift::None))
}

fn shifted(text: &str, old: &str) -> Vec<Match> {
    whole_lines(text, old, |there, wanted| {
        let (t, w) = there.iter().zip(wanted).find(|(_, w)| !w.is_empty())?;
        let shift = if let Some(by) = t.strip_suffix(w.as_str()) {
            Shift::Deeper(by.to_string())
        } else {
            Shift::Shallower(w.strip_suffix(t.as_str())?.to_string())
        };
        let (Shift::Deeper(by) | Shift::Shallower(by)) = &shift else { return None };
        if by.is_empty() || !by.chars().all(|c| c == ' ' || c == '\t') {
            return None;
        }
        let same = |t: &String, w: &String| match &shift {
            _ if w.is_empty() || t.is_empty() => t == w,
            Shift::Deeper(by) => t.strip_prefix(by.as_str()) == Some(w),
            _ => w.strip_prefix(by.as_str()) == Some(t),
        };
        there.iter().zip(wanted).all(|(t, w)| same(t, w)).then_some(shift)
    })
}

/// Places where `fits` accepts whole lines of the file for the lines of `old`; both without trailing
/// spaces.
fn whole_lines(text: &str, old: &str, fits: impl Fn(&[String], &[String]) -> Option<Shift>) -> Vec<Match> {
    let norm = |l: &str| l.trim_end().chars().map(plain).collect::<String>();
    let ends_with_newline = old.ends_with('\n');
    let wanted: Vec<String> = old.strip_suffix('\n').unwrap_or(old).split('\n').map(norm).collect();
    if wanted.iter().all(String::is_empty) {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for line in text.split('\n') {
        lines.push(norm(line));
        spans.push(at..at + line.len());
        at += line.len() + 1;
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + wanted.len() <= lines.len() {
        if let Some(shift) = fits(&lines[i..i + wanted.len()], &wanted) {
            let end = spans[i + wanted.len() - 1].end;
            let end = if ends_with_newline && end < text.len() { end + 1 } else { end };
            out.push(Match { range: spans[i].start..end, shift });
            i += wanted.len();
        } else {
            i += 1;
        }
    }
    out
}

/// `12: code` on every line means the text was copied from read's output.
fn strip_line_numbers(text: &str) -> Option<String> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        if line.is_empty() {
            out.push("");
            continue;
        }
        let (n, rest) = line.split_once(':')?;
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push(rest.strip_prefix(' ').unwrap_or(rest));
    }
    out.iter().any(|l| !l.is_empty()).then(|| out.join("\n"))
}

/// The part of the file that shares the most lines with what was looked for, numbered.
pub(super) fn closest(text: &str, old: &str) -> Option<String> {
    let wanted: Vec<&str> = old.lines().map(str::trim).collect();
    let lines: Vec<&str> = text.lines().collect();
    if wanted.is_empty() || lines.is_empty() || lines.len() > 50_000 {
        return None;
    }
    let mut votes: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (w, want) in wanted.iter().enumerate().filter(|(_, w)| w.len() > 3).take(60) {
        for (l, _) in lines.iter().enumerate().filter(|(_, l)| l.trim() == *want) {
            if let Some(start) = l.checked_sub(w) {
                *votes.entry(start).or_default() += want.len();
            }
        }
    }
    let start = votes.into_iter().max_by_key(|(start, n)| (*n, std::cmp::Reverse(*start))).map(|(s, _)| s).or_else(|| {
        // No line matches as a whole: the line that shares the most words with the first one.
        let first = wanted.iter().find(|w| w.len() > 3)?;
        let words: std::collections::HashSet<&str> = first.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| w.len() > 2).collect();
        let score = |l: &str| l.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| words.contains(w)).count();
        let (at, n) = lines.iter().enumerate().map(|(i, l)| (i, score(l))).max_by_key(|(i, n)| (*n, std::cmp::Reverse(*i)))?;
        (n * 2 >= words.len().max(1)).then_some(at)
    })?;
    let end = (start + wanted.len().clamp(3, 25)).min(lines.len());
    Some(lines[start..end].iter().enumerate().map(|(i, l)| format!("{}: {l}", start + i + 1)).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_text_is_replaced_once_or_everywhere() {
        assert_eq!(replace("a b a", "b", "c", false).unwrap(), ("a c a".into(), 1));
        assert_eq!(replace("a b a", "a", "c", true).unwrap(), ("c b c".into(), 2));
        let e = replace("a\nb\na", "a", "c", false).unwrap_err();
        assert!(e.contains("2 times (at lines 1, 3)"), "{e}");
        assert!(replace("a", "a", "a", false).is_err());
    }

    #[test]
    fn typographic_and_trailing_space_differences_still_match() {
        assert_eq!(replace("say “hi” – now", "\"hi\" -", "bye", false).unwrap().0, "say bye now");
        assert_eq!(replace("é let x = 1;  \n  y();\t\nz", "let x = 1;\n  y();\n", "q\n", false).unwrap_err().contains("not found"), true);
        assert_eq!(replace("let x = 1;  \n  y();\t\nz", "let x = 1;\n  y();\n", "q\n", false).unwrap().0, "q\nz");
        // Indentation is meaning; it is never guessed.
        assert!(replace("    foo();\n", "foo();\nbar();", "x", false).is_err());
    }

    #[test]
    fn a_block_indented_differently_as_a_whole_matches_and_the_new_text_moves_along() {
        let file = "impl A {\n    fn f() {\n        a();\n\n        b();\n    }\n}\n";
        assert_eq!(
            replace(file, "fn f() {\n    a();\n\n    b();\n}", "fn f() {\n    c();\n}", false).unwrap().0,
            "impl A {\n    fn f() {\n        c();\n    }\n}\n"
        );
        assert_eq!(replace("a:\n  b\n  c\n", "    b\n    c\n", "    d\n", false).unwrap().0, "a:\n  d\n");
        // Not the same shift on every line, or new text that can't follow it: refused.
        assert!(replace(file, "fn f() {\n  a();\n\n  b();\n}", "x", false).is_err());
        assert!(replace("a:\n  b\n  c\n", "    b\n    c\n", "d\n", false).is_err());
        // Still has to be unique.
        assert!(replace("  a\n  b\n    a\n    b\n", "x\n", "y", false).is_err());
        assert!(replace(" a\n b\n  a\n  b\n", "a\nb", "c", false).unwrap_err().contains("2 times"));
    }

    #[test]
    fn copied_line_numbers_are_understood() {
        assert_eq!(replace("fn a() {\n    b();\n}\n", "1: fn a() {\n2:     b();", "1: fn a() {\n2:     c();", false).unwrap().0, "fn a() {\n    c();\n}\n");
    }

    #[test]
    fn a_miss_says_what_is_there_instead() {
        let e = replace("one\nlet total = sum(items);\nthree", "let total = add(items);", "x", false).unwrap_err();
        assert!(e.contains("2: let total = sum(items);"), "{e}");
        let e = replace("let total = sum(items);", "old code", "let total = sum(items);", false).unwrap_err();
        assert!(e.contains("already in the file"), "{e}");
    }
}
