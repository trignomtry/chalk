//! `read`: files and folders.

use super::super::Inner;
use super::super::prompt::nearby_instructions;
use super::super::util::floor_boundary;
use super::files::{self, display};
use super::{MAX_BYTES, MAX_LINES, Outcome, Tool, define, num_arg, path_arg};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_LINE: usize = 2_000;

pub(super) fn definition() -> Value {
    define(
        "read",
        "Read a text file or list a directory.\n\n- Lines are returned as `<line>: <content>`; the prefix is not part of the file.\n- Returns up to 2000 lines or 50 KB from `offset`. For a larger file, continue with a higher offset, or use grep to find the part you need.\n- Don't re-read a file you just edited; the edit would have failed if it hadn't worked.\n- Images and other binary files can't be shown.",
        json!({
            "path": { "type": "string", "description": "File or directory to read, absolute or relative to the working directory" },
            "offset": { "type": "integer", "description": "Line (or directory entry) to start at, counted from 1" },
            "limit": { "type": "integer", "description": "Maximum number of lines to return (default 2000)" }
        }),
        &["path"],
    )
}

pub(super) async fn run(inner: &Arc<Inner>, args: &Value) -> Tool {
    let requested = path_arg(args).unwrap_or(".");
    let target = files::open(inner, requested).await?;
    let path = target.absolute.as_path();
    let offset = num_arg(args, &["offset"]).unwrap_or(1).max(1) as usize;
    let limit = num_arg(args, &["limit"]).unwrap_or(MAX_LINES as u64).clamp(1, MAX_LINES as u64) as usize;
    let meta = std::fs::metadata(path).map_err(|e| missing(inner, path, &target.shown, &e))?;
    if meta.is_dir() {
        return list(path, &target.shown, offset, limit);
    }
    if !meta.is_file() {
        return Err(format!("{} is not a regular file.", target.shown));
    }
    if let Some(kind) = picture(path) {
        return Err(format!(
            "{} is {kind}, and you can't view images here. Don't try to extract its content with OCR or scripts. Work from the user's words and the code; if what it shows really matters, say in your final message that you could not see it.",
            target.shown
        ));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{} is too large to read ({} MB). Use grep on it, or shell tools such as head and sed.", target.shown, meta.len() / 1_048_576));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", target.shown))?;
    if bytes.iter().take(8_192).any(|b| *b == 0) {
        return Err(format!("{} is a binary file ({} bytes) and can't be shown as text.", target.shown, bytes.len()));
    }
    let text = String::from_utf8_lossy(&bytes);
    let total = text.lines().count();
    files::mark_seen(inner, path);
    if total == 0 {
        return Ok(Outcome::ok(format!("{} exists but is empty.", target.shown)));
    }
    if offset > total {
        return Err(format!("Offset {offset} is past the end of {}, which has {total} lines.", target.shown));
    }
    let mut out = String::new();
    let mut last = offset - 1;
    for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let shown = if line.len() > MAX_LINE { format!("{}… (line cut at {MAX_LINE} characters)", &line[..floor_boundary(line, MAX_LINE)]) } else { line.to_string() };
        if !out.is_empty() && out.len() + shown.len() > MAX_BYTES {
            break;
        }
        out.push_str(&format!("{}: {shown}\n", i + 1));
        last = i + 1;
    }
    let mut result = format!("Read file {}, lines {offset}-{last} of {total}\n{out}", target.shown);
    if last < total {
        result.push_str(&format!("[Output truncated. Continue reading with offset: {}]", last + 1));
    }
    result.push_str(&nearby_instructions(inner, path));
    Ok(Outcome::ok(result).detail(format!("Read {} ({} lines)", target.shown, last + 1 - offset)))
}

fn list(path: &Path, shown: &str, offset: usize, limit: usize) -> Tool {
    let rd = std::fs::read_dir(path).map_err(|e| format!("Could not list {shown}: {e}"))?;
    let mut entries: Vec<String> = rd
        .flatten()
        .map(|e| {
            // Follow links, so a linked folder is shown as one.
            let dir = std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir());
            format!("{}{}", e.file_name().to_string_lossy(), if dir { "/" } else { "" })
        })
        .collect();
    entries.sort();
    let total = entries.len();
    if total == 0 {
        return Ok(Outcome::ok(format!("{shown} is an empty directory.")));
    }
    let page: Vec<String> = entries.into_iter().skip(offset - 1).take(limit).collect();
    let last = offset - 1 + page.len();
    let mut out = format!("Directory {shown} ({total} entries)\n{}", page.join("\n"));
    if last < total {
        out.push_str(&format!("\n[Output truncated. Continue reading with offset: {}]", last + 1));
    }
    Ok(Outcome::ok(out).detail(format!("Listed {shown} ({total} entries)")))
}

fn picture(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "ico" | "icns" => Some("an image"),
        "mp4" | "mov" | "webm" | "mkv" => Some("a video"),
        "pdf" => Some("a PDF"),
        _ => None,
    }
}

/// A missing file, with what the model probably meant.
fn missing(inner: &Inner, path: &Path, shown: &str, e: &std::io::Error) -> String {
    if e.kind() != std::io::ErrorKind::NotFound {
        return format!("Could not read {shown}: {e}");
    }
    let mut dir = path.parent();
    while let Some(d) = dir.filter(|d| !d.is_dir()) {
        dir = d.parent();
    }
    // Never look around outside the project uninvited.
    let Some(dir) = dir.filter(|d| d.starts_with(&inner.project_root)) else { return format!("File not found: {shown}") };
    if path.parent() != Some(dir) {
        return format!("File not found: {shown}. Its folder doesn't exist either; the nearest existing folder is {}.", display(inner, dir));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let stem = name.split('.').next().unwrap_or(&name).to_string();
    let mut similar: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    let s = n.split('.').next().unwrap_or(&n).to_string();
                    !stem.is_empty() && !s.is_empty() && (n.contains(&stem) || name.contains(&s))
                })
                .map(|e| display(inner, &e.path()))
                .collect()
        })
        .unwrap_or_default();
    similar.sort();
    similar.truncate(3);
    if similar.is_empty() { format!("File not found: {shown}") } else { format!("File not found: {shown}. Did you mean one of these?\n{}", similar.join("\n")) }
}
