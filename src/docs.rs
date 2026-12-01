//! Universal file intake: safe storage helpers, text extraction for the
//! document formats Chalk can read without external services, classification,
//! subject inference, date and requirement extraction.
//!
//! Scanned PDFs and images have no text layer. Chalk stores them, says so
//! plainly, and asks for notes rather than inventing content.

use std::io::{Cursor, Read};

use chrono::{Datelike, Local, NaiveDate};
use sha2::{Digest, Sha256};

use crate::learner::LearnerData;

#[derive(Debug, Clone, Default)]
pub struct ExtractedFile {
    pub text: String,
    pub pages: i32,
    /// A human-readable note when extraction was partial or impossible.
    pub note: String,
    pub doc_type: String,
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', ' ']).to_string();
    if trimmed.is_empty() {
        "upload".into()
    } else {
        trimmed.chars().take(120).collect()
    }
}

pub fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn display_title(name: &str) -> String {
    let stem = name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(name)
        .replace(['_', '-'], " ");
    let clean = stem.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        "Uploaded file".into()
    } else {
        let mut chars: String = clean.chars().take(100).collect();
        if clean.chars().count() > 100 {
            chars.push('…');
        }
        chars
    }
}

pub fn extract(file_name: &str, mime: &str, bytes: &[u8]) -> ExtractedFile {
    let ext = extension(file_name);
    let mut out = ExtractedFile::default();
    match ext.as_str() {
        "pdf" => match pdf_extract::extract_text_from_mem(bytes) {
            Ok(text) => {
                out.text = cleanup_text(&text);
                out.pages = text.matches('\u{000c}').count() as i32 + 1;
                if out.text.trim().len() < 40 {
                    out.note = "The PDF has little or no selectable text. It may be a scan; upload notes or a text version for study generation.".into();
                }
            }
            Err(e) => {
                out.note = format!(
                    "Could not read text from this PDF ({e}). The original is stored safely; add notes or a text version."
                );
            }
        },
        "docx" => match read_zip_xml(bytes, "word/document.xml") {
            Ok(xml) => {
                out.text = cleanup_text(&xml_text(&xml));
                if out.text.trim().is_empty() {
                    out.note = "This Word file had no readable text.".into();
                }
            }
            Err(e) => out.note = format!("Could not read this Word file ({e})."),
        },
        "pptx" => match read_pptx(bytes) {
            Ok(text) => {
                out.text = cleanup_text(&text);
                if out.text.trim().is_empty() {
                    out.note = "This presentation had no readable slide text.".into();
                }
            }
            Err(e) => out.note = format!("Could not read this presentation ({e})."),
        },
        "xlsx" => match read_xlsx(bytes) {
            Ok(text) => {
                out.text = cleanup_text(&text);
                if out.text.trim().is_empty() {
                    out.note = "This spreadsheet had no readable cell text.".into();
                }
            }
            Err(e) => out.note = format!("Could not read this spreadsheet ({e})."),
        },
        "html" | "htm" => {
            out.text = cleanup_text(&strip_html(&String::from_utf8_lossy(bytes)));
        }
        "txt" | "md" | "markdown" | "csv" | "tsv" | "json" | "rtf" => {
            out.text = cleanup_text(&String::from_utf8_lossy(bytes));
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" => {
            out.note = "Image stored. Chalk cannot read text inside images without OCR, so it will use any notes you add rather than guessing at the content.".into();
        }
        _ => {
            if mime.starts_with("text/") {
                out.text = cleanup_text(&String::from_utf8_lossy(bytes));
            } else {
                out.note = format!(
                    "Stored “{file_name}”. This format has no built-in text extractor; add a note or a PDF/text version to use it for study materials."
                );
            }
        }
    }
    if out.text.len() > 240_000 {
        // `String::truncate` panics inside a multi-byte character.
        let mut cut = 240_000;
        while !out.text.is_char_boundary(cut) {
            cut -= 1;
        }
        out.text.truncate(cut);
    }
    out.doc_type = classify(file_name, &out.text);
    out
}

fn read_zip_xml(bytes: &[u8], path: &str) -> Result<String, String> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("invalid zip: {e}"))?;
    let mut file = archive
        .by_name(path)
        .map_err(|e| format!("missing {path}: {e}"))?;
    let mut xml = String::new();
    file.read_to_string(&mut xml)
        .map_err(|e| format!("could not read {path}: {e}"))?;
    Ok(xml)
}

fn read_pptx(bytes: &[u8]) -> Result<String, String> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("invalid zip: {e}"))?;
    let mut slides: Vec<(u32, String)> = Vec::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = file.name().to_string();
        if !name.starts_with("ppt/slides/slide") || !name.ends_with(".xml") {
            continue;
        }
        let num: u32 = name
            .trim_start_matches("ppt/slides/slide")
            .trim_end_matches(".xml")
            .parse()
            .unwrap_or(0);
        let mut xml = String::new();
        file.read_to_string(&mut xml).map_err(|e| e.to_string())?;
        slides.push((num, xml));
    }
    slides.sort_by_key(|(n, _)| *n);
    let mut out = String::new();
    for (_, xml) in slides {
        out.push_str(&xml_text(&xml));
        out.push('\n');
    }
    Ok(out)
}

fn read_xlsx(bytes: &[u8]) -> Result<String, String> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("invalid zip: {e}"))?;
    let mut shared = Vec::new();
    if let Ok(mut f) = archive.by_name("xl/sharedStrings.xml") {
        let mut xml = String::new();
        f.read_to_string(&mut xml).map_err(|e| e.to_string())?;
        // Shared strings are <si> entries; concatenate the <t> text in each.
        for si in xml.split("<si").skip(1) {
            let text = xml_text(si.split("</si>").next().unwrap_or(""));
            shared.push(text);
        }
    }
    let mut sheets: Vec<(u32, String)> = Vec::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = file.name().to_string();
        if !name.starts_with("xl/worksheets/sheet") || !name.ends_with(".xml") {
            continue;
        }
        let num: u32 = name
            .trim_start_matches("xl/worksheets/sheet")
            .trim_end_matches(".xml")
            .parse()
            .unwrap_or(0);
        let mut xml = String::new();
        file.read_to_string(&mut xml).map_err(|e| e.to_string())?;
        sheets.push((num, xml));
    }
    sheets.sort_by_key(|(n, _)| *n);
    let mut out = String::new();
    for (_, xml) in sheets {
        for row in xml.split("<row").skip(1) {
            let mut cells = Vec::new();
            for cell in row.split("<c").skip(1) {
                let raw = xml_text(cell);
                if let Some(v) = xml_value(cell, "v") {
                    if cell.contains("t=\"s\"")
                        && let Ok(idx) = v.parse::<usize>()
                        && let Some(s) = shared.get(idx)
                    {
                        cells.push(s.clone());
                        continue;
                    }
                    if !raw.trim().is_empty() {
                        cells.push(raw);
                        continue;
                    }
                    cells.push(v);
                } else if !raw.trim().is_empty() {
                    cells.push(raw);
                }
            }
            if !cells.is_empty() {
                out.push_str(&cells.join("\t"));
                out.push('\n');
            }
        }
    }
    Ok(out)
}

/// Extract visible text from XML/HTML fragments without pulling a full parser.
fn xml_text(xml: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in xml.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' => {
                in_tag = false;
                let t = tag.trim().to_ascii_lowercase();
                if t == "w:p" || t == "a:p" || t == "p" || t == "br" || t == "/w:p" || t == "/a:p" {
                    out.push('\n');
                } else if t == "w:tab" || t == "tab" {
                    out.push('\t');
                }
            }
            _ if in_tag => tag.push(c),
            _ => out.push(c),
        }
    }
    decode_entities(&out)
}

fn xml_value(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(decode_entities(&xml[start..end]))
}

fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut in_script = false;
    let mut tag = String::new();
    for c in html.chars() {
        if in_tag {
            if c == '>' {
                let t = tag.trim().to_ascii_lowercase();
                if t.starts_with("script") {
                    in_script = true;
                } else if t.starts_with("/script") {
                    in_script = false;
                } else if matches!(
                    t.as_str(),
                    "br" | "p" | "/p" | "div" | "/div" | "li" | "/li"
                ) {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                in_tag = false;
                tag.clear();
            } else {
                tag.push(c);
            }
        } else if c == '<' {
            in_tag = true;
        } else if !in_script {
            out.push(c);
        }
    }
    decode_entities(&out)
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "—")
        .replace("&ndash;", "–")
}

fn cleanup_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank_lines = 0;
    for line in s.replace('\r', "\n").lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank_lines += 1;
            if blank_lines <= 1 {
                out.push('\n');
            }
        } else {
            blank_lines = 0;
            out.push_str(&line);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

pub fn classify(file_name: &str, text: &str) -> String {
    let hay = format!("{} {}", file_name.to_lowercase(), text.to_lowercase());
    if hay.contains("syllabus") || hay.contains("course outline") || hay.contains("course schedule")
    {
        "syllabus".into()
    } else if hay.contains("review guide")
        || hay.contains("study guide")
        || hay.contains("review sheet")
        || hay.contains("exam review")
        || hay.contains("midterm review")
        || (hay.contains("review")
            && (hay.contains("exam")
                || hay.contains("unit")
                || hay.contains("final")
                || hay.contains("midterm")
                || hay.contains("test")))
    {
        "review_guide".into()
    } else if hay.contains("rubric")
        || hay.contains("assignment instructions")
        || hay.contains("prompt:")
        || hay.contains("deliverables")
        || hay.contains("grading criteria")
    {
        "assignment".into()
    } else if hay.contains("worksheet") || hay.contains("practice problems") {
        "worksheet".into()
    } else if hay.contains("lecture") || hay.contains("slides") || hay.contains("chapter") {
        "slides".into()
    } else if hay.contains("notes") || hay.contains("summary") {
        "notes".into()
    } else {
        "other".into()
    }
}

/// Scores subject names against the file name and text, preferring real token
/// overlap over substring accidents.
pub fn infer_subject(data: &LearnerData, title: &str, text: &str) -> Option<String> {
    if data.subjects.is_empty() {
        return None;
    }
    let hay = format!(
        "{} {}",
        title.to_lowercase(),
        text.chars().take(12_000).collect::<String>().to_lowercase()
    );
    let tokens: std::collections::HashSet<String> = hay
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .map(str::to_string)
        .collect();
    let mut scored: Vec<(i32, &str)> = Vec::new();
    for s in data.active_subjects() {
        let name = s.name.to_lowercase();
        let mut score = 0;
        for word in name.split(|c: char| !c.is_alphanumeric()) {
            if word.len() <= 2 {
                continue;
            }
            if tokens.contains(word) {
                score += 4;
            }
        }
        // Common subject abbreviations and course-specific words.
        for alias in aliases(&name) {
            if tokens.contains(alias) {
                score += 5;
            }
        }
        if hay.contains(&name) {
            score += 8;
        }
        if score > 0 {
            scored.push((score, s.id.as_str()));
        }
    }
    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    match scored.first() {
        Some((score, id)) if *score >= 4 => Some((*id).to_string()),
        _ => {
            // With one active subject, ownership is unambiguous.
            let active = data.active_subjects();
            if active.len() == 1 {
                Some(active[0].id.clone())
            } else {
                None
            }
        }
    }
}

fn aliases(name: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    for (needle, list) in [
        (
            "gov",
            vec![
                "government",
                "civics",
                "federalist",
                "constitution",
                "congress",
            ],
        ),
        ("phys", vec!["physics", "mechanics", "kinematics", "force"]),
        ("calc", vec!["calculus", "derivative", "integral", "limit"]),
        ("bio", vec!["biology", "cell", "respiration", "dna"]),
        ("chem", vec!["chemistry", "molecule", "reaction"]),
        ("lit", vec!["literature", "novel", "poem", "essay"]),
        ("english", vec!["literature", "novel", "poem", "essay"]),
        ("span", vec!["spanish", "vocabulario", "gramática"]),
        ("hist", vec!["history", "revolution", "war", "treaty"]),
    ] {
        let lower = name.to_lowercase();
        if lower.contains(needle) {
            out.extend(list);
        }
    }
    out
}

/// Finds dates in common syllabus/review-sheet forms, returning YYYY-MM-DD.
pub fn extract_dates(text: &str) -> Vec<(String, String)> {
    let this_year = Local::now().year();
    let mut out: Vec<(String, String)> = Vec::new();
    let lower = text.to_lowercase();
    let months = [
        ("january", 1),
        ("february", 2),
        ("march", 3),
        ("april", 4),
        ("may", 5),
        ("june", 6),
        ("july", 7),
        ("august", 8),
        ("september", 9),
        ("october", 10),
        ("november", 11),
        ("december", 12),
        ("jan", 1),
        ("feb", 2),
        ("mar", 3),
        ("apr", 4),
        ("jun", 6),
        ("jul", 7),
        ("aug", 8),
        ("sep", 9),
        ("sept", 9),
        ("oct", 10),
        ("nov", 11),
        ("dec", 12),
    ];
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.len() < 4 || line.len() > 400 {
            continue;
        }
        let low = line.to_lowercase();
        // YYYY-MM-DD
        if let Some(date) = find_iso_date(line) {
            out.push((date, line.to_string()));
            continue;
        }
        // MM/DD or M/D (optionally with /YY or /YYYY)
        if let Some(date) = find_slash_date(line, this_year) {
            out.push((date, line.to_string()));
            continue;
        }
        // Month D
        let mut found = false;
        for (name, month) in months {
            if let Some(pos) = low.find(name) {
                let rest = &line[pos + name.len()..];
                let mut digits = String::new();
                let mut started = false;
                for c in rest.chars() {
                    if c.is_ascii_digit() {
                        digits.push(c);
                        started = true;
                    } else if started {
                        break;
                    } else if c == ',' || c == ' ' || c == '.' || c == 's' {
                        continue;
                    } else {
                        break;
                    }
                }
                if let Ok(day) = digits.parse::<u32>()
                    && (1..=31).contains(&day)
                    && let Some(d) = NaiveDate::from_ymd_opt(this_year, month, day)
                {
                    out.push((d.format("%Y-%m-%d").to_string(), line.to_string()));
                    found = true;
                    break;
                }
            }
        }
        if found {
            continue;
        }
        // "in N days" and "next Friday" are intentionally not turned into dates:
        // guessing would create false calendar entries.
        let _ = idx;
        let _ = &lower;
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    out.truncate(60);
    out
}

fn find_iso_date(line: &str) -> Option<String> {
    if !line.is_ascii() {
        return None;
    }
    let bytes = line.as_bytes();
    for i in 0..bytes.len().saturating_sub(9) {
        let chunk = &line[i..i + 10];
        if chunk.as_bytes().get(4) == Some(&b'-')
            && chunk.as_bytes().get(7) == Some(&b'-')
            && chunk[..4].chars().all(|c| c.is_ascii_digit())
            && chunk[5..7].chars().all(|c| c.is_ascii_digit())
            && chunk[8..10].chars().all(|c| c.is_ascii_digit())
            && NaiveDate::parse_from_str(chunk, "%Y-%m-%d").is_ok()
        {
            return Some(chunk.to_string());
        }
    }
    None
}

fn find_slash_date(line: &str, year: i32) -> Option<String> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    for part in &parts {
        let clean = part.trim_matches(|c: char| !c.is_ascii_digit() && c != '/');
        let bits: Vec<&str> = clean.split('/').collect();
        if bits.len() < 2 || bits[0].len() > 2 || bits[1].len() > 2 {
            continue;
        }
        let (Ok(m), Ok(d)) = (bits[0].parse::<u32>(), bits[1].parse::<u32>()) else {
            continue;
        };
        let y = parts
            .get(2)
            .and_then(|x| x.parse::<i32>().ok())
            .map(|y| if y < 100 { 2000 + y } else { y })
            .unwrap_or(year);
        if let Some(date) = NaiveDate::from_ymd_opt(y, m, d) {
            return Some(date.format("%Y-%m-%d").to_string());
        }
    }
    None
}

/// Pulls explicit checklist/requirement lines from assignment instructions.
pub fn extract_requirements(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.len() < 4 || t.len() > 240 {
            continue;
        }
        let lower = t.to_lowercase();
        let bullet = t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with("• ")
            || t.chars().next().is_some_and(|c| c.is_ascii_digit())
                && (t.contains(". ") || t.contains(") "));
        let requirement_words = [
            "must ",
            "should ",
            "include ",
            "submit ",
            "write ",
            "read ",
            "complete ",
            "use ",
            "cite ",
            "explain ",
            "analyze ",
            "answer ",
            "requirements",
            "deliverable",
            "grading",
        ];
        if bullet || requirement_words.iter().any(|w| lower.contains(w)) {
            let clean = t
                .trim_start_matches(|c: char| {
                    c.is_ascii_digit() || c == '-' || c == '*' || c == '•' || c == ')' || c == '.'
                })
                .trim();
            if clean.len() >= 6 {
                out.push(clean.chars().take(200).collect());
            }
        }
    }
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out.truncate(12);
    out
}

/// Connects a document to the most plausible existing task by title/topic
/// overlap and subject.
pub fn match_event(
    data: &LearnerData,
    title: &str,
    text: &str,
    subject_id: Option<&str>,
) -> Option<String> {
    let doc_words: std::collections::HashSet<String> = format!("{} {}", title, text)
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 3)
        .map(str::to_string)
        .collect();
    let mut scored: Vec<(i32, &str)> = Vec::new();
    for e in data
        .events
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "assignment" | "exam"))
    {
        if let Some(sid) = subject_id
            && e.subject_id.as_deref().is_some_and(|x| x != sid)
        {
            continue;
        }
        let title_words: std::collections::HashSet<String> = e
            .title
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 3)
            .map(str::to_string)
            .collect();
        let overlap = title_words.intersection(&doc_words).count() as i32;
        let mut score = overlap;
        if subject_id.is_some() && e.subject_id.as_deref() == subject_id {
            score += 2;
        }
        if e.completed {
            score -= 5;
        }
        if score > 1 {
            scored.push((score, e.id.as_str()));
        }
    }
    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    scored.first().map(|(_, id)| (*id).to_string())
}

/// Extracts a short excerpt around a topic for source citations.
pub fn excerpt_for(text: &str, topic: &str) -> String {
    let lower = text.to_lowercase();
    let needle = topic.to_lowercase();
    if let Some(pos) = lower.find(&needle) {
        let start = pos.saturating_sub(120);
        let end = (pos + 360).min(text.len());
        return text[start..end].trim().to_string();
    }
    text.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_stable_and_filename_is_safe() {
        assert_eq!(hash_bytes(b"hello"), hash_bytes(b"hello"));
        assert_ne!(hash_bytes(b"hello"), hash_bytes(b"world"));
        assert_eq!(safe_file_name("../../etc/passwd"), "passwd");
        assert!(safe_file_name("my notes (1).pdf").contains("my notes"));
    }

    #[test]
    fn extracts_dates() {
        let dates = extract_dates("Essay due 12/04\nFinal exam December 17\nnothing here");
        assert!(dates.iter().any(|(d, _)| d.ends_with("-12-04")));
        assert!(dates.iter().any(|(d, _)| d.ends_with("-12-17")));
    }

    #[test]
    fn extracts_requirements_and_classifies() {
        let text = "Assignment instructions\n- Submit a 3 page essay\n- Cite at least two sources\nComplete the worksheet";
        let reqs = extract_requirements(text);
        assert!(reqs.len() >= 2);
        assert_eq!(classify("essay.docx", text), "assignment");
        assert_eq!(
            classify("midterm review guide.pdf", "review guide"),
            "review_guide"
        );
        assert_eq!(classify("syllabus.pdf", "course schedule"), "syllabus");
    }

    #[test]
    fn handles_unicode_html_without_panicking() {
        let text = strip_html("<p>Résumé — 日本語</p><script>alert('x')</script><p>Done</p>");
        assert!(text.contains("Résumé"));
        assert!(!text.contains("alert"));
        assert!(text.contains("Done"));
    }

    #[test]
    fn extracts_docx_like_xml() {
        let xml = "<w:p><w:r><w:t>Hello</w:t></w:r></w:p><w:p><w:r><w:t>World</w:t></w:r></w:p>";
        let text = xml_text(xml);
        assert!(text.contains("Hello"));
        assert!(text.contains("World"));
    }
}
