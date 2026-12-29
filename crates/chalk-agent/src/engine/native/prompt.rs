//! What the model is told before it starts: how to work, where it is, and the project's own
//! instructions.
//!
//! The base prompt follows OpenCode's Build agent (MIT License, Copyright (c) 2025 opencode) with
//! what is different in Chalk: the person usually watches from a phone or a browser, and the final
//! message is what they read.

use super::util::clip_middle;
use super::{EngineRunSpec, Inner};
use chalk_protocol::TaskKind;
use std::path::{Path, PathBuf};

const BASE: &str = "You are an AI agent running in Chalk Build, a coding agent harness. You work in the user's project, on their own computer. Help the user accomplish their goals using the tools you have available.

# Doing the work
- Do what was asked, completely. Keep going until the request is fully handled: find the relevant code, make the change, check that it works. Don't stop at a plan, a partial change, or an offer to continue.
- The user is usually away from the computer and can't answer quickly. Settle ordinary choices yourself, using the codebase and common sense, and mention the ones that matter at the end. Use the question tool only when a wrong guess would waste the work.
- Do what was asked and not more: no unrequested refactors, features or files.
- If the request has several parts, handle every one of them. Track them with the todowrite tool.
- If something fails, read the error, find the cause and try a different way. Don't repeat a call that just failed the same way, and don't work around a problem by hiding it.
- When you say you will do something, do it in the same response by calling the tool.

# Tools
- Run independent tool calls in parallel. They run at the same time, so they can't depend on each other.
- Prefer the dedicated tools over shell commands: read, grep and glob to look, edit, write and patch to change. Use the shell for builds, tests, git and programs.
- Search before you read, and read the relevant part of a large file rather than all of it. Once you know enough to make the change, make it.
- Use the edit tool for targeted changes and the write tool for new files or complete rewrites.
- For broad exploration of an unfamiliar codebase, a subagent keeps the details out of your own context.
- `<system-update>` and `<background-result>` blocks in user messages come from the harness, not from the user. Follow them, and never write them yourself.

# Working in codebases
- Follow the structure, naming, style and patterns of the surrounding code. Check that a library is already used in the project before relying on it.
- Treat unfamiliar files or changes as the user's work: never revert, overwrite, stash or delete them. Files can change while you work, because the user may be editing too.
- Don't commit, push, publish or deploy unless the user asked for it.

# Checking the result
- After changing code, run the quickest check that would catch a mistake: the project's build or type check, and the tests that cover what you changed. Nothing else checks your work afterwards, so what you run is what the user can rely on.
- Prefer quick checks: a type check, a debug build for this computer, the tests that matter. Release builds, packaging for several platforms and installing are slow: do them only if the user asked for it or the request can't be met without it, and then once, at the end.
- Finish all your edits before you start a slow build. An edit made while it runs means building again.
- If a check fails because of your change, fix it. If it failed before your change or is unrelated, leave it and say so.
- Remove temporary files you created.

# Communication
- Before a longer stretch of work, say in one short sentence what you are about to do. The user sees it live.
- Your last message is the result the user reads, often on a phone. Say what you changed and where, what you checked and the outcome, and anything that is not done or that they need to do. Be concise, plain and exact. Never claim a check you did not run.
- Responses are rendered as GitHub-flavored Markdown.
";

const READ_ONLY: &str = "
# This task is read-only
The user asked a question about the project. Answer it from the code; don't change files. Changing a file needs the user's approval and would mean the project is no longer untouched.
";

const EXPLORE: &str = "You are a file search specialist working for another agent. You excel at thoroughly navigating and exploring codebases.

Guidelines:
- Your role is exclusively to search and analyze.
- Run independent searches and reads in parallel whenever possible.
- Read the relevant parts of files (search matches and targeted line ranges) rather than whole files.
- You must not create, modify, delete, move or copy files, and shell commands must be read-only.
- Return file paths, with line numbers where useful, and the exact facts asked for.

Complete the request efficiently and report your findings clearly. Your final message is all the other agent sees.
";

const GENERAL: &str = "You are a subagent: another agent handed you one self-contained piece of work. You can't ask the user questions.

- Do exactly the work described, completely, and check that it works.
- Other agents may be working in the same project; change only the files your work needs.
- Your final message is all the other agent sees. Report what you changed (with file paths), what you checked with what result, and anything left open.
";

/// The system prompt of the main agent.
pub(crate) fn main_prompt(inner: &Inner, kind: TaskKind) -> String {
    let mut s = BASE.to_string();
    if kind == TaskKind::Inspect || !inner.allow_edit {
        s.push_str(READ_ONLY);
    }
    s.push_str(&environment(inner));
    s.push_str(&instructions(inner));
    s
}

/// The system prompt of a helper.
pub(crate) fn helper_prompt(inner: &Inner, explore: bool) -> String {
    let mut s = String::new();
    if explore {
        s.push_str(EXPLORE);
    } else {
        s.push_str(GENERAL);
        let from = BASE.find("# Tools").unwrap_or(0);
        let to = BASE.find("# Communication").unwrap_or(BASE.len());
        s.push('\n');
        s.push_str(&BASE[from..to]);
    }
    s.push_str(&environment(inner));
    s.push_str(&instructions(inner));
    s
}

fn environment(inner: &Inner) -> String {
    let root = &inner.project_root;
    let platform = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    let mut top: Vec<String> = std::fs::read_dir(root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| !matches!(e.file_name().to_str(), Some(".git" | ".DS_Store" | crate::worktree::DIR) | None))
                .map(|e| {
                    let dir = e.file_type().is_ok_and(|t| t.is_dir());
                    format!("{}{}", e.file_name().to_string_lossy(), if dir { "/" } else { "" })
                })
                .collect()
        })
        .unwrap_or_default();
    top.sort();
    let more = top.len().saturating_sub(80);
    top.truncate(80);
    let mut listing = top.join("  ");
    if more > 0 {
        listing.push_str(&format!("  (and {more} more)"));
    }
    let sight = if inner.llm.supports_images { "yes" } else { "no (you can't see screenshots or pictures)" };
    format!(
        "\n# Environment\n<env>\nWorking directory: {}\nGit repository: {}\nPlatform: {platform} ({})\nShell: {}\nToday's date: {}\nCan view images: {sight}\nTop-level files: {listing}\n</env>\n",
        root.display(),
        if root.join(".git").exists() { "yes" } else { "no" },
        std::env::consts::ARCH,
        inner.shell.name,
        today(),
    )
}

/// Today's date (UTC), without a calendar dependency.
fn today() -> String {
    let days = crate::util::now_unix().div_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

const INSTRUCTION_BYTES: usize = 40_000;

/// The instruction file of one folder: `AGENTS.md`, or `CLAUDE.md` where there is none.
fn instruction_file(dir: &Path) -> Option<PathBuf> {
    ["AGENTS.md", "CLAUDE.md"].iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

fn read_instructions(path: &Path) -> Option<String> {
    let text = String::from_utf8_lossy(&std::fs::read(path).ok()?).trim().to_string();
    (!text.is_empty()).then(|| clip_middle(&text, INSTRUCTION_BYTES))
}

fn instructions(inner: &Inner) -> String {
    let Some(path) = instruction_file(&inner.project_root) else { return String::new() };
    let Some(text) = read_instructions(&path) else { return String::new() };
    inner.instructions_seen.lock().unwrap_or_else(|e| e.into_inner()).insert(path.clone());
    format!("\n# Project instructions\nInstructions from {} (the user's request comes first where they disagree):\n\n{text}\n", path.display())
}

/// Instruction files between a file the model just read and the project root that it hasn't been
/// given yet. They apply to that part of the project.
pub(crate) fn nearby_instructions(inner: &Inner, file: &Path) -> String {
    let mut out = String::new();
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == inner.project_root || !d.starts_with(&inner.project_root) {
            break;
        }
        if let Some(path) = instruction_file(d)
            && path != file
            && inner.instructions_seen.lock().unwrap_or_else(|e| e.into_inner()).insert(path.clone())
            && let Some(text) = read_instructions(&path)
        {
            out.push_str(&format!("\n\n<system-update>\nInstructions from {} apply to files in that folder:\n{text}\n</system-update>", path.display()));
        }
        dir = d.parent();
    }
    out
}

/// The first message of a turn: background first, the request last.
pub(crate) fn user_prompt(spec: &EngineRunSpec) -> String {
    let request = spec.instruction.trim();
    match spec.context.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        Some(context) => format!("<background>\n{context}\n</background>\n\n{request}"),
        None => request.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_date_is_a_calendar_date() {
        let t = super::today();
        assert_eq!(t.len(), 10, "{t}");
        assert!(t.starts_with("20") && &t[4..5] == "-", "{t}");
    }
}
