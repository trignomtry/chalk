//! Instructure Canvas LMS course-material tools for the agent, the course import pipeline and its REST helpers.
//!
//! Everything here is read-only against Canvas: it only calls the GET-only client in
//! `instructure.rs`. What it *writes* is Chalk's own data: subjects and library documents.
//!
//! The agent model is small, so there are few tools with short descriptions and flat
//! parameters; course names are matched loosely ("bio", "gov 101"); outcomes say plainly
//! what happened. Every string that came from Canvas is untrusted data (a teacher, or
//! anyone who can post an announcement, could write instructions into it), so tool output
//! carrying Canvas text starts with [`DATA_LABEL`] and never contains the access token.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::{
    AppState,
    instructure::{
        self, Announcement, Canvas, CanvasFile, Course, CourseAssignment, CourseMatch, DATA_LABEL,
        Module, PageInfo, clean_inline, human_size,
    },
    docs,
    learner::{Document, LearnerData, MemoryItem, Provenance, new_id, now, today_local},
    store,
    tools::{ToolContext, ToolOutcome, tool},
    worker,
    workspace::{self, JOB_DOCUMENT_PROCESS},
};

/// Size budget for `canvas_course_overview`.
const OVERVIEW_MAX_CHARS: usize = 3500;
/// Characters returned per `canvas_read` part.
const READ_PART_CHARS: usize = 4000;

/// A single agent-initiated import stops after this long and says what is left.
const TOOL_BUDGET: Duration = Duration::from_secs(90);
/// Background (button-started) imports get more room.
const BACKGROUND_COURSE_BUDGET: Duration = Duration::from_secs(240);
const BACKGROUND_TOTAL_BUDGET: Duration = Duration::from_secs(20 * 60);
/// Files fetched per course per call; the rest are picked up by running the import again.
const MAX_FILES_PER_CALL: usize = 80;
const MAX_PAGES_PER_CALL: usize = 100;
const FETCH_CONCURRENCY: usize = 4;
/// One document keeps at most this much extracted text.
const MAX_DOC_CHARS: usize = 120_000;
/// Same threshold the document worker uses: shorter text isn't worth a processing job.
const MIN_PROCESS_CHARS: usize = 40;
const FLUSH_EVERY: usize = 6;

// ---- tool schemas ----------------------------------------------------------------------------------

/// Tool schemas, offered only when the student has connected Canvas. Descriptions stay
/// under 120 characters so a small model can hold all of them at once.
pub fn definitions(ctx: &ToolContext) -> Vec<Value> {
    if ctx.canvas.is_none() {
        return Vec::new();
    }
    let course = json!({
        "type": "string",
        "description": "Course id, name or code, like bio or gov 101"
    });
    vec![
        tool(
            "canvas_list_courses",
            "List the student's Canvas courses with ids and whether each is already imported into Chalk.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "canvas_course_overview",
            "Browse one Canvas course: syllabus, modules, files, pages, announcements, upcoming work.",
            json!({
                "type": "object",
                "properties": { "course": course.clone() },
                "required": ["course"]
            }),
        ),
        tool(
            "canvas_read",
            "Read a Canvas syllabus, page, file, announcement or assignment as text. Use ids from the overview.",
            json!({
                "type": "object",
                "properties": {
                    "course": course.clone(),
                    "kind": { "type": "string", "enum": ["syllabus", "page", "file", "announcement", "assignment"] },
                    "id": { "type": "string", "description": "Page name, file id, or announcement/assignment id or title" },
                    "part": { "type": "integer", "description": "Part number of long text (default 1)" }
                },
                "required": ["course", "kind"]
            }),
        ),
        tool(
            "canvas_import_course",
            "Import a Canvas course's syllabus, pages, files and announcements into Chalk's library.",
            json!({
                "type": "object",
                "properties": { "course": course },
                "required": ["course"]
            }),
        ),
    ]
}

pub async fn execute(ctx: &ToolContext, name: &str, args: &Value) -> Option<ToolOutcome> {
    let out = match name {
        "canvas_list_courses" => list_courses(ctx).await,
        "canvas_course_overview" => course_overview(ctx, args).await,
        "canvas_read" => read_item(ctx, args).await,
        "canvas_import_course" => import_course_tool(ctx, args).await,
        _ => return None,
    };
    Some(out)
}

// ---- small helpers -----------------------------------------------------------------------------------

/// A string argument, tolerant of the model sending a number (`"course": 12345`).
fn arg(args: &Value, key: &str) -> String {
    match args.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn int_arg(args: &Value, key: &str) -> Option<i64> {
    match args.get(key) {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

fn canvas_of(ctx: &ToolContext) -> Result<&Canvas, ToolOutcome> {
    ctx.canvas
        .as_ref()
        .ok_or_else(|| ToolOutcome::err("Canvas isn't connected for this student."))
}

fn canvas_err(e: instructure::CanvasError) -> ToolOutcome {
    ToolOutcome::err(format!("Canvas error: {e}"))
}

/// Cuts to `max` characters (adds an ellipsis when it cut).
fn trunc(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// One line of at most `max` characters from multi-line text.
fn excerpt(s: &str, max: usize) -> String {
    trunc(&clean_inline(s, usize::MAX), max)
}

/// Cuts at the last line break before `max` characters.
fn trunc_lines(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut = s.char_indices().nth(max).map(|(i, _)| i).unwrap_or(s.len());
    let head = &s[..cut];
    let end = head.rfind('\n').unwrap_or(head.len());
    format!("{}\n…", head[..end].trim_end())
}

/// "Oct 9" for an RFC 3339 timestamp, in local time.
fn short_day(rfc3339: &str) -> String {
    DateTime::parse_from_rfc3339(rfc3339)
        .map(|d| d.with_timezone(&Local).format("%b %-d").to_string())
        .unwrap_or_else(|_| rfc3339.chars().take(10).collect())
}

fn course_label(c: &Course) -> String {
    if c.code.is_empty() || c.name.to_lowercase().contains(&c.code.to_lowercase()) {
        c.name.clone()
    } else {
        format!("{} ({})", c.name, c.code)
    }
}

fn course_choices<'a>(courses: impl IntoIterator<Item = &'a Course>) -> String {
    let lines: Vec<String> = courses
        .into_iter()
        .take(10)
        .map(|c| format!("- id {} · {}", c.id, course_label(c)))
        .collect();
    format!("{DATA_LABEL}\n{}", lines.join("\n"))
}

/// The digits that follow `/<keyword>/` in a Canvas link, or the whole text when it is a number.
fn numeric_ref(q: &str, keyword: &str) -> Option<String> {
    let q = q.trim();
    if instructure::is_valid_id(q) {
        return Some(q.to_string());
    }
    let marker = format!("/{keyword}/");
    let at = q.find(&marker)? + marker.len();
    let digits: String = q[at..].chars().take_while(char::is_ascii_digit).collect();
    instructure::is_valid_id(&digits).then_some(digits)
}

/// How many of a course's documents came from Canvas, when the last one changed, and its subject.
#[derive(Default, Clone, Debug)]
struct ImportedInfo {
    items: usize,
    last_at: i64,
    subject_id: Option<String>,
}

fn course_of_ref(canvas_ref: &str) -> Option<&str> {
    canvas_ref
        .strip_prefix("course:")?
        .split(':')
        .next()
        .filter(|s| !s.is_empty())
}

fn imported_info(data: &LearnerData) -> HashMap<String, ImportedInfo> {
    let mut map: HashMap<String, ImportedInfo> = HashMap::new();
    for d in &data.documents {
        if let Some(cid) = course_of_ref(&d.canvas_ref) {
            let e = map.entry(cid.to_string()).or_default();
            e.items += 1;
            e.last_at = e.last_at.max(d.updated_at);
            if e.subject_id.is_none() {
                e.subject_id = d.subject_id.clone();
            }
        }
    }
    map
}

fn day_of_epoch(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&Local).format("%b %-d").to_string())
        .unwrap_or_default()
}

/// Finds the course the model or student meant. With no name given, a class tutor
/// defaults to its own subject and a student with one course gets that course.
async fn resolve_course(
    ctx: &ToolContext,
    canvas: &Canvas,
    query: &str,
) -> Result<Course, ToolOutcome> {
    let courses = canvas.courses().await.map_err(canvas_err)?;
    if courses.is_empty() {
        return Err(ToolOutcome::err(
            "This student has no active Canvas courses.",
        ));
    }
    let mut q = query.trim().to_string();
    if q.is_empty()
        && let Some(sid) = &ctx.subject_id
        && let Ok(Some(name)) = ctx
            .st
            .learners
            .read(&ctx.username, |d| d.subject(sid).map(|s| s.name.clone()))
    {
        q = name;
    }
    if q.is_empty() {
        if courses.len() == 1 {
            return Ok(courses[0].clone());
        }
        return Err(ToolOutcome::err(format!(
            "Which course? Pass course as an id or name.\n{}",
            course_choices(&courses)
        )));
    }
    match instructure::match_course(&courses, &q) {
        CourseMatch::One(c) => Ok(c.clone()),
        CourseMatch::Many(list) => Err(ToolOutcome::err(format!(
            "“{}” fits several courses; pass the id of one.\n{}",
            clean_inline(&q, 40),
            course_choices(list)
        ))),
        CourseMatch::None => Err(ToolOutcome::err(format!(
            "No Canvas course matches “{}”. The student's courses:\n{}",
            clean_inline(&q, 40),
            course_choices(&courses)
        ))),
    }
}

// ---- canvas_list_courses -----------------------------------------------------------------------------

async fn list_courses(ctx: &ToolContext) -> ToolOutcome {
    let canvas = match canvas_of(ctx) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let courses = match canvas.courses().await {
        Ok(c) => c,
        Err(e) => return canvas_err(e),
    };
    if courses.is_empty() {
        return ToolOutcome::ok(
            "No active courses.",
            "Canvas shows no active courses for this student.",
        );
    }
    let info = ctx
        .st
        .learners
        .read(&ctx.username, imported_info)
        .unwrap_or_default();
    let mut out = format!("{DATA_LABEL}\n{} active courses:\n", courses.len());
    let mut imported = 0;
    for c in &courses {
        let term = if c.term.is_empty() {
            String::new()
        } else {
            format!(" · {}", c.term)
        };
        let state = match info.get(&c.id) {
            Some(i) => {
                imported += 1;
                format!("imported ({} items, {})", i.items, day_of_epoch(i.last_at))
            }
            None => "not imported".to_string(),
        };
        out.push_str(&format!(
            "- id {} · {}{} · {}\n",
            c.id,
            course_label(c),
            term,
            state
        ));
    }
    out.push_str("Pass the id to canvas_course_overview, or to canvas_import_course to add it to the library.");
    ToolOutcome::ok(
        format!("{} courses ({} imported)", courses.len(), imported),
        out,
    )
}

// ---- canvas_course_overview ----------------------------------------------------------------------------

/// What each part of an overview request returned (an error string where Canvas refused).
struct OverviewData<'a> {
    course: &'a Course,
    imported: Option<&'a ImportedInfo>,
    syllabus: Result<String, String>,
    modules: Result<Vec<Module>, String>,
    pages: Result<Vec<PageInfo>, String>,
    files: Result<Vec<CanvasFile>, String>,
    announcements: Result<Vec<Announcement>, String>,
    assignments: Result<Vec<CourseAssignment>, String>,
}

/// Maps a Canvas error to a short phrase; "forbidden/not found" on a course section
/// almost always means the teacher hid that tab from students.
fn section_error(e: instructure::CanvasError) -> String {
    if e.is_unavailable() {
        "hidden from students in this course".to_string()
    } else {
        e.to_string()
    }
}

fn file_ext(f: &CanvasFile) -> String {
    let e = docs::extension(&f.file_name);
    if !e.is_empty() {
        return e;
    }
    f.content_type
        .rsplit('/')
        .next()
        .unwrap_or("")
        .chars()
        .take(8)
        .collect()
}

fn build_overview(d: &OverviewData, now: DateTime<Utc>) -> String {
    let c = d.course;
    let mut out = format!("{DATA_LABEL}\n");
    let term = if c.term.is_empty() {
        String::new()
    } else {
        format!(" · {}", c.term)
    };
    let code = if c.code.is_empty() {
        String::new()
    } else {
        format!(" ({})", c.code)
    };
    out.push_str(&format!(
        "COURSE {}{} · id {}{}\n",
        trunc(&c.name, 60),
        code,
        c.id,
        term
    ));
    out.push_str(&match d.imported {
        Some(i) => format!(
            "IN CHALK: imported, {} items (last change {})\n",
            i.items,
            day_of_epoch(i.last_at)
        ),
        None => {
            "IN CHALK: not imported yet (canvas_import_course adds it to the library)\n".to_string()
        }
    });

    out.push_str(&match &d.syllabus {
        Ok(t) if !t.trim().is_empty() => format!(
            "SYLLABUS (canvas_read kind=syllabus): {}\n",
            excerpt(t, 300)
        ),
        Ok(_) => "SYLLABUS: none on the Syllabus tab (look in files)\n".to_string(),
        Err(e) => format!("SYLLABUS: unavailable ({e})\n"),
    });

    out.push_str(&match &d.assignments {
        Ok(a) => {
            let mut upcoming: Vec<&CourseAssignment> = a
                .iter()
                .filter(|a| {
                    a.due_at
                        .as_deref()
                        .and_then(|d| DateTime::parse_from_rfc3339(d).ok())
                        .is_some_and(|d| d.with_timezone(&Utc) >= now)
                })
                .collect();
            upcoming.sort_by(|x, y| x.due_at.cmp(&y.due_at));
            if upcoming.is_empty() {
                format!(
                    "DUE SOON: nothing upcoming ({} assignments in total)\n",
                    a.len()
                )
            } else {
                let shown: Vec<String> = upcoming
                    .iter()
                    .take(6)
                    .map(|a| {
                        let pts = a.points.map(|p| format!(", {p} pts")).unwrap_or_default();
                        format!(
                            "{} {} (id {}{})",
                            short_day(a.due_at.as_deref().unwrap_or("")),
                            trunc(&a.name, 45),
                            a.id,
                            pts
                        )
                    })
                    .collect();
                format!("DUE SOON: {}\n", shown.join("; "))
            }
        }
        Err(e) => format!("DUE SOON: unavailable ({e})\n"),
    });

    out.push_str(&match &d.modules {
        Ok(m) if m.is_empty() => "MODULES: none\n".to_string(),
        Ok(m) => {
            let shown: Vec<String> = m
                .iter()
                .take(6)
                .map(|m| {
                    format!(
                        "{} ({} items)",
                        trunc(&m.name, 35),
                        m.items_count.max(m.items.len())
                    )
                })
                .collect();
            let more = if m.len() > 6 {
                format!(" · +{} more", m.len() - 6)
            } else {
                String::new()
            };
            format!("MODULES ({}): {}{}\n", m.len(), shown.join(" · "), more)
        }
        Err(e) => format!("MODULES: unavailable ({e})\n"),
    });

    out.push_str(&match &d.announcements {
        Ok(a) if a.is_empty() => "ANNOUNCEMENTS: none recently\n".to_string(),
        Ok(a) => {
            let shown: Vec<String> = a
                .iter()
                .take(4)
                .map(|a| {
                    format!(
                        "{} “{}” (id {})",
                        short_day(&a.posted_at),
                        trunc(&a.title, 50),
                        a.id
                    )
                })
                .collect();
            format!("ANNOUNCEMENTS (newest): {}\n", shown.join("; "))
        }
        Err(e) => format!("ANNOUNCEMENTS: unavailable ({e})\n"),
    });

    out.push_str(&match &d.files {
        Ok(f) if f.is_empty() => "FILES: none\n".to_string(),
        Ok(f) => {
            let (readable, other): (Vec<&CanvasFile>, Vec<&CanvasFile>) = f
                .iter()
                .partition(|f| classify_file(&f.file_name, &f.content_type).is_ok());
            let shown: Vec<String> = readable
                .iter()
                .take(10)
                .map(|f| {
                    format!(
                        "{} ({}, {}, id {})",
                        trunc(&f.name, 40),
                        file_ext(f),
                        human_size(f.size),
                        f.id
                    )
                })
                .collect();
            let mut line = format!("FILES ({}): {}", f.len(), shown.join("; "));
            if readable.len() > 10 {
                line.push_str(&format!("; +{} more readable", readable.len() - 10));
            }
            if !other.is_empty() {
                line.push_str(&format!(
                    "; {} videos/images/archives not readable",
                    other.len()
                ));
            }
            line.push('\n');
            line
        }
        Err(e) => format!("FILES: unavailable ({e})\n"),
    });

    out.push_str(&match &d.pages {
        Ok(p) if p.is_empty() => "PAGES: none\n".to_string(),
        Ok(p) => {
            let shown: Vec<String> = p
                .iter()
                .take(8)
                .map(|p| format!("“{}” (id {})", trunc(&p.title, 35), trunc(&p.slug, 28)))
                .collect();
            let more = if p.len() > 8 {
                format!("; +{} more", p.len() - 8)
            } else {
                String::new()
            };
            format!("PAGES ({}): {}{}\n", p.len(), shown.join("; "), more)
        }
        Err(e) => format!("PAGES: unavailable ({e})\n"),
    });

    out.push_str("Full text: canvas_read with course, kind and id. Add everything to the library: canvas_import_course.");
    // Sections are in order of usefulness, and every list is capped, so even a huge course
    // fits; if it somehow doesn't, whole lines at the end go first.
    trunc_lines(&out, OVERVIEW_MAX_CHARS)
}

async fn course_overview(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let canvas = match canvas_of(ctx) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let course = match resolve_course(ctx, canvas, &arg(args, "course")).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    let id = course.id.as_str();
    let (syllabus, modules, pages, files, announcements, assignments) = tokio::join!(
        canvas.syllabus(id),
        canvas.modules(id),
        canvas.pages(id),
        canvas.files(id),
        canvas.announcements(id, 60),
        canvas.assignments(id)
    );
    let info = ctx
        .st
        .learners
        .read(&ctx.username, imported_info)
        .unwrap_or_default();
    let data = OverviewData {
        course: &course,
        imported: info.get(id),
        syllabus: syllabus.map_err(section_error),
        modules: modules.map_err(section_error),
        pages: pages.map_err(section_error),
        files: files.map_err(section_error),
        announcements: announcements.map_err(section_error),
        assignments: assignments.map_err(section_error),
    };
    ToolOutcome::ok(
        format!("Looked through {}", course_label(&course)),
        build_overview(&data, Utc::now()),
    )
}

// ---- canvas_read ---------------------------------------------------------------------------------------

#[derive(Clone)]
struct ReadItem {
    title: String,
    text: String,
    /// Plain-language remark (for example "no text layer").
    note: String,
}

type ReadCache = Mutex<HashMap<String, (Instant, String, ReadItem)>>;

/// Recently read items, so asking for part 2 of a long PDF doesn't download it again.
fn read_cache() -> &'static ReadCache {
    static CACHE: OnceLock<ReadCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

const READ_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const READ_CACHE_MAX: usize = 24;

fn cache_get(key: &str) -> Option<(String, ReadItem)> {
    let map = read_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.get(key)
        .filter(|(at, _, _)| at.elapsed() < READ_CACHE_TTL)
        .map(|(_, label, item)| (label.clone(), item.clone()))
}

fn cache_put(key: String, label: String, item: ReadItem) {
    let mut map = read_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, (at, _, _)| at.elapsed() < READ_CACHE_TTL);
    if map.len() >= READ_CACHE_MAX
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (at, _, _))| *at)
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    map.insert(key, (Instant::now(), label, item));
}

fn normalize_kind(raw: &str) -> Option<&'static str> {
    let k = raw.trim().to_lowercase();
    if k.contains("syllab") {
        Some("syllabus")
    } else if k.contains("page") || k.contains("wiki") {
        Some("page")
    } else if k.contains("file") || k.contains("doc") || k.contains("pdf") || k.contains("slide") {
        Some("file")
    } else if k.contains("announce") || k.contains("news") {
        Some("announcement")
    } else if k.contains("assign") || k.contains("homework") {
        Some("assignment")
    } else {
        None
    }
}

enum Pick<'a, T> {
    One(&'a T),
    Many(Vec<&'a T>),
    Nothing,
}

/// Picks an item by id (or a link containing it) first, then by loose title match.
fn pick_item<'a, T>(
    items: &'a [T],
    query: &str,
    keyword: &str,
    id: impl Fn(&T) -> &str,
    title: impl Fn(&T) -> &str,
) -> Pick<'a, T> {
    if let Some(num) = numeric_ref(query, keyword)
        && let Some(hit) = items.iter().find(|i| id(i) == num)
    {
        return Pick::One(hit);
    }
    let mut scored: Vec<(u32, &T)> = items
        .iter()
        .map(|i| (instructure::name_match_score(query, title(i), "", ""), i))
        .filter(|(s, _)| *s >= 50)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0));
    match scored.as_slice() {
        [] => Pick::Nothing,
        [(_, one)] => Pick::One(one),
        [(a, one), (b, _), ..] if *a >= *b + 10 => Pick::One(one),
        [(best, _), ..] => {
            let best = *best;
            Pick::Many(
                scored
                    .iter()
                    .filter(|(s, _)| *s + 10 > best)
                    .map(|(_, i)| *i)
                    .take(6)
                    .collect(),
            )
        }
    }
}

fn options_text<T>(items: &[T], id: impl Fn(&T) -> String, title: impl Fn(&T) -> String) -> String {
    let lines: Vec<String> = items
        .iter()
        .take(8)
        .map(|i| format!("- id {}: {}", id(i), trunc(&title(i), 60)))
        .collect();
    format!("{DATA_LABEL}\n{}", lines.join("\n"))
}

/// Resolves `query` among `items` or explains what to pass instead.
fn resolve_in<'a, T>(
    kind: &str,
    items: &'a [T],
    query: &str,
    keyword: &str,
    id: impl Fn(&T) -> &str + Copy,
    title: impl Fn(&T) -> &str + Copy,
) -> Result<&'a T, String> {
    if items.is_empty() {
        return Err(format!("This course has no {kind}s on Canvas."));
    }
    if query.trim().is_empty() {
        return Err(format!(
            "Which {kind}? Pass id as one of:\n{}",
            options_text(items, |i| id(i).to_string(), |i| title(i).to_string())
        ));
    }
    match pick_item(items, query, keyword, id, title) {
        Pick::One(i) => Ok(i),
        Pick::Many(list) => Err(format!(
            "“{}” fits several {kind}s; pass the id of one:\n{}",
            clean_inline(query, 40),
            options_text(&list, |i| id(i).to_string(), |i| title(i).to_string())
        )),
        Pick::Nothing => Err(format!(
            "No {kind} matches “{}”. Some of this course's {kind}s:\n{}",
            clean_inline(query, 40),
            options_text(items, |i| id(i).to_string(), |i| title(i).to_string())
        )),
    }
}

/// Whether Chalk can read a Canvas file; `Ok` gives the file name to extract text by
/// (an extension is added when only the content type says what it is), `Err` the reason
/// it is skipped.
fn classify_file(file_name: &str, mime: &str) -> Result<String, &'static str> {
    const READABLE: [&str; 12] = [
        "pdf", "docx", "pptx", "xlsx", "txt", "md", "markdown", "csv", "tsv", "html", "htm", "rtf",
    ];
    let ext = docs::extension(file_name);
    if READABLE.contains(&ext.as_str()) {
        return Ok(file_name.to_string());
    }
    let m = mime.trim().to_ascii_lowercase();
    let by_mime = match m.as_str() {
        "application/pdf" => Some("pdf"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("docx"),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => Some("pptx"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some("xlsx"),
        "text/plain" => Some("txt"),
        "text/html" => Some("html"),
        "text/csv" => Some("csv"),
        "text/markdown" => Some("md"),
        _ => None,
    };
    if let Some(e) = by_mime {
        return Ok(format!("{file_name}.{e}"));
    }
    let is = |exts: &[&str]| exts.contains(&ext.as_str());
    if m.starts_with("video/")
        || is(&[
            "mp4", "mov", "avi", "mkv", "webm", "m4v", "wmv", "mpg", "mpeg",
        ])
    {
        Err("videos")
    } else if m.starts_with("audio/") || is(&["mp3", "wav", "m4a", "aac", "flac", "ogg"]) {
        Err("audio files")
    } else if m.starts_with("image/")
        || is(&[
            "png", "jpg", "jpeg", "gif", "webp", "heic", "bmp", "svg", "tif", "tiff",
        ])
    {
        Err("images")
    } else if is(&["zip", "rar", "7z", "tar", "gz", "tgz"]) || m.contains("zip") {
        Err("archives")
    } else if is(&[
        "doc", "ppt", "xls", "odt", "odp", "ods", "pages", "key", "numbers",
    ]) {
        Err("old Office formats (save as PDF or DOCX)")
    } else if m.starts_with("text/") {
        Ok(format!("{file_name}.txt"))
    } else {
        Err("other file types")
    }
}

/// A downloaded and extracted Canvas file.
struct FileText {
    text: String,
    note: String,
    pages: i32,
    doc_type: String,
    hash: String,
    size: u64,
    mime: String,
}

/// Downloads a Canvas file (bounded by `deadline`) and extracts its text with `docs.rs`.
async fn fetch_file_text(
    canvas: &Canvas,
    file: &CanvasFile,
    deadline: Option<Instant>,
) -> Result<FileText, String> {
    let extract_name = classify_file(&file.file_name, &file.content_type).map_err(|reason| {
        format!(
            "“{}” can't be read ({reason}). Chalk reads PDF, Word, PowerPoint, Excel and text files.",
            trunc(&file.name, 60)
        )
    })?;
    let limit = deadline
        .map(|d| d.saturating_duration_since(Instant::now()))
        .unwrap_or(Duration::from_secs(70))
        .min(Duration::from_secs(70));
    if limit.is_zero() {
        return Err("ran out of time".to_string());
    }
    let dl = tokio::time::timeout(limit, canvas.download_file(file))
        .await
        .map_err(|_| format!("“{}” took too long to download.", trunc(&file.name, 60)))?
        .map_err(|e| e.to_string())?;
    let hash = docs::hash_bytes(&dl.bytes);
    let size = dl.bytes.len() as u64;
    let mime = if dl.content_type.is_empty() {
        file.content_type.clone()
    } else {
        dl.content_type.clone()
    };
    let mime_for_extract = mime.clone();
    let bytes = dl.bytes;
    let ex = tokio::task::spawn_blocking(move || {
        docs::extract(&extract_name, &mime_for_extract, &bytes)
    })
    .await
    .map_err(|_| format!("Couldn't read “{}”.", trunc(&file.name, 60)))?;
    Ok(FileText {
        text: ex.text,
        note: ex.note,
        pages: ex.pages,
        doc_type: ex.doc_type,
        hash,
        size,
        mime,
    })
}

/// Splits text into parts of about `max` characters, breaking at line ends where possible.
fn split_parts(text: &str, max: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if rest.chars().count() <= max {
            parts.push(rest.to_string());
            break;
        }
        let cut = rest
            .char_indices()
            .nth(max)
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let split = rest[..cut]
            .rfind('\n')
            .filter(|i| *i > cut / 2)
            .map(|i| i + 1)
            .unwrap_or(cut);
        parts.push(rest[..split].trim_end().to_string());
        rest = rest[split..].trim_start();
    }
    parts
}

fn render_part(label: &str, item: &ReadItem, part: usize) -> String {
    if item.text.trim().is_empty() {
        let note = if item.note.is_empty() {
            "It has no readable text."
        } else {
            item.note.as_str()
        };
        return format!("{DATA_LABEL} {label}\n{note}");
    }
    let parts = split_parts(&item.text, READ_PART_CHARS);
    let total = parts.len();
    if part > total {
        return format!(
            "{DATA_LABEL} {label}\nThat item only has {total} part{}.",
            if total == 1 { "" } else { "s" }
        );
    }
    let mut out = format!("{DATA_LABEL} {label}");
    if total > 1 {
        out.push_str(&format!(" · part {part} of {total}"));
    }
    out.push_str("\n---\n");
    out.push_str(&parts[part - 1]);
    out.push_str("\n---");
    if !item.note.is_empty() {
        out.push_str(&format!("\nNote: {}", item.note));
    }
    if part < total {
        out.push_str(&format!(
            "\nMore: call canvas_read again with the same course, kind and id and part={}.",
            part + 1
        ));
    }
    out
}

async fn read_item(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let canvas = match canvas_of(ctx) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let course_q = arg(args, "course");
    let id = arg(args, "id");
    let part = int_arg(args, "part").unwrap_or(1).clamp(1, 500) as usize;
    let Some(kind) = normalize_kind(&arg(args, "kind")) else {
        return ToolOutcome::err(
            "kind must be one of: syllabus, page, file, announcement, assignment.",
        );
    };
    // The tutor scope is part of the key: an empty `course` means a different course in each class chat.
    let key = format!(
        "{}|{}|{}|{kind}|{}",
        ctx.username,
        ctx.subject_id.as_deref().unwrap_or(""),
        course_q.to_lowercase(),
        id.to_lowercase()
    );
    let (label, item) = match cache_get(&key) {
        Some(hit) => hit,
        None => {
            let course = match resolve_course(ctx, canvas, &course_q).await {
                Ok(c) => c,
                Err(e) => return e,
            };
            let item = match fetch_read_item(canvas, &course, kind, &id).await {
                Ok(i) => i,
                Err(msg) => return ToolOutcome::err(msg),
            };
            let label = format!(
                "{} · {kind} “{}”",
                trunc(&course.name, 60),
                trunc(&item.title, 80)
            );
            cache_put(key, label.clone(), item.clone());
            (label, item)
        }
    };
    let parts = split_parts(&item.text, READ_PART_CHARS).len();
    let summary = if parts > 1 {
        format!(
            "Read {kind} “{}” (part {} of {parts})",
            trunc(&item.title, 60),
            part.min(parts)
        )
    } else {
        format!("Read {kind} “{}”", trunc(&item.title, 60))
    };
    ToolOutcome::ok(summary, render_part(&label, &item, part))
}

async fn fetch_read_item(
    canvas: &Canvas,
    course: &Course,
    kind: &str,
    id: &str,
) -> Result<ReadItem, String> {
    let cid = course.id.as_str();
    let err = |e: instructure::CanvasError| format!("Canvas error: {e}");
    match kind {
        "syllabus" => {
            let text = canvas.syllabus(cid).await.map_err(err)?;
            let mut note = String::new();
            if text.trim().is_empty() {
                // Many teachers upload the syllabus as a file instead of using the Syllabus tab.
                if let Ok(files) = canvas.files(cid).await
                    && let Some(f) = files
                        .iter()
                        .find(|f| f.name.to_lowercase().contains("syllabus"))
                {
                    note = format!(
                        "The Syllabus tab is empty, but there is a file “{}”: canvas_read kind=file id={}.",
                        trunc(&f.name, 60),
                        f.id
                    );
                } else {
                    note = "This course has no syllabus on Canvas.".to_string();
                }
            }
            Ok(ReadItem {
                title: "Syllabus".into(),
                text,
                note,
            })
        }
        "page" => {
            let slug_guess = id
                .rsplit("/pages/")
                .next()
                .unwrap_or(id)
                .split(['?', '#'])
                .next()
                .unwrap_or(id)
                .trim();
            let pages = canvas.pages(cid).await;
            let slug = match pages {
                Ok(list) => {
                    if let Some(p) = list.iter().find(|p| {
                        p.slug.eq_ignore_ascii_case(slug_guess)
                            || (!p.page_id.is_empty() && p.page_id == slug_guess)
                    }) {
                        p.slug.clone()
                    } else {
                        resolve_in(
                            "page",
                            &list,
                            id,
                            "pages",
                            |p: &PageInfo| p.slug.as_str(),
                            |p: &PageInfo| p.title.as_str(),
                        )?
                        .slug
                        .clone()
                    }
                }
                // Page list hidden: try the name as the page address.
                Err(_) if !slug_guess.is_empty() => slug_guess.to_string(),
                Err(e) => return Err(err(e)),
            };
            let page = canvas.page(cid, &slug).await.map_err(err)?;
            Ok(ReadItem {
                title: page.info.title,
                text: page.text,
                note: String::new(),
            })
        }
        "file" => {
            let file = if let Some(fid) = numeric_ref(id, "files") {
                canvas.file(&fid).await.map_err(err)?
            } else {
                let files = canvas.files(cid).await.map_err(err)?;
                resolve_in(
                    "file",
                    &files,
                    id,
                    "files",
                    |f: &CanvasFile| f.id.as_str(),
                    |f: &CanvasFile| f.name.as_str(),
                )?
                .clone()
            };
            let ft = fetch_file_text(canvas, &file, None).await?;
            let note = if ft.text.trim().is_empty() {
                let why = if ft.note.is_empty() {
                    "It has no readable text."
                } else {
                    ft.note.as_str()
                };
                format!(
                    "“{}” has no text layer I can read (a scan or image-only file?). {why}",
                    trunc(&file.name, 60)
                )
            } else {
                ft.note
            };
            Ok(ReadItem {
                title: file.name,
                text: ft.text,
                note,
            })
        }
        "announcement" => {
            let list = canvas.announcements(cid, 400).await.map_err(err)?;
            let a = resolve_in(
                "announcement",
                &list,
                id,
                "discussion_topics",
                |a: &Announcement| a.id.as_str(),
                |a: &Announcement| a.title.as_str(),
            )?;
            Ok(ReadItem {
                title: a.title.clone(),
                text: format!("Posted {}\n\n{}", short_day(&a.posted_at), a.text),
                note: String::new(),
            })
        }
        "assignment" => {
            let list = canvas.assignments(cid).await.map_err(err)?;
            let a = resolve_in(
                "assignment",
                &list,
                id,
                "assignments",
                |a: &CourseAssignment| a.id.as_str(),
                |a: &CourseAssignment| a.name.as_str(),
            )?;
            Ok(ReadItem {
                title: a.name.clone(),
                text: assignment_text(a),
                note: String::new(),
            })
        }
        _ => Err("kind must be one of: syllabus, page, file, announcement, assignment.".into()),
    }
}

/// An assignment as a document: its name, due date and points, then the instructions.
fn assignment_text(a: &CourseAssignment) -> String {
    let mut s = a.name.clone();
    if let Some(due) = &a.due_at {
        s.push_str(&format!("\nDue: {}", short_day(due)));
    }
    if let Some(p) = a.points {
        s.push_str(&format!("\nPoints: {p}"));
    }
    if !a.submission_types.is_empty() {
        s.push_str(&format!("\nSubmission: {}", a.submission_types.join(", ")));
    }
    if a.text.trim().is_empty() {
        s.push_str("\n\n(No description on Canvas.)");
    } else {
        s.push_str("\n\n");
        s.push_str(&a.text);
    }
    s
}

// ---- import: documents ---------------------------------------------------------------------------------

/// One piece of course material ready to be filed as a library document.
#[derive(Clone, Debug)]
struct Prepared {
    canvas_ref: String,
    /// Canvas' own "updated" marker (empty when the content hash is the only signal).
    version: String,
    /// syllabus, modules, page, file, announcement or assignment
    kind: &'static str,
    title: String,
    file_name: String,
    mime: String,
    size: u64,
    url: Option<String>,
    content: String,
    hash: String,
    note: String,
    pages: i32,
    doc_type: String,
}

fn text_item(
    canvas_ref: String,
    version: String,
    kind: &'static str,
    title: &str,
    text: String,
    url: Option<String>,
) -> Prepared {
    let title = trunc(&clean_inline(title, 200), 100);
    let content: String = text.chars().take(MAX_DOC_CHARS).collect();
    let doc_type = match kind {
        "syllabus" => "syllabus".to_string(),
        "assignment" => "assignment".to_string(),
        _ => docs::classify(&title, &content),
    };
    Prepared {
        canvas_ref,
        version,
        kind,
        file_name: format!("{}.txt", docs::safe_file_name(&title)),
        mime: "text/plain".into(),
        size: content.len() as u64,
        hash: docs::hash_bytes(format!("{title}\n{content}").as_bytes()),
        url,
        title,
        content,
        note: String::new(),
        pages: 0,
        doc_type,
    }
}

fn file_item(course_id: &str, file: &CanvasFile, ft: FileText) -> Prepared {
    let mut note = ft.note;
    let content: String = ft.text.chars().take(MAX_DOC_CHARS).collect();
    if ft.text.chars().count() > MAX_DOC_CHARS {
        note = format!("Kept the first {MAX_DOC_CHARS} characters. {note}")
            .trim()
            .to_string();
    }
    if content.trim().is_empty() && note.is_empty() {
        note = "No readable text in this file.".into();
    }
    Prepared {
        canvas_ref: format!("course:{course_id}:file:{}", file.id),
        version: file_version(file),
        kind: "file",
        title: docs::display_title(&file.name),
        file_name: docs::safe_file_name(&file.file_name),
        mime: ft.mime,
        size: ft.size,
        url: Some(file.html_url.clone()).filter(|u| !u.is_empty()),
        content,
        hash: ft.hash,
        note,
        pages: ft.pages,
        doc_type: ft.doc_type,
    }
}

fn file_version(f: &CanvasFile) -> String {
    format!("{}|{}", f.updated_at, f.size)
}

fn initial_status(p: &Prepared) -> &'static str {
    if p.content.trim().chars().count() >= MIN_PROCESS_CHARS {
        "pending"
    } else {
        "ready"
    }
}

#[derive(Default, Debug)]
struct WriteStats {
    new: BTreeMap<&'static str, usize>,
    updated: BTreeMap<&'static str, usize>,
    unchanged: usize,
    no_text: usize,
    titles: Vec<String>,
}

/// Files `items` under `subject_id`, deduplicating on the Canvas reference (updating the
/// document in place when its content changed) and then on content hash (so a file the
/// student already uploaded isn't added twice). Documents with real text are left
/// "pending" and get the same document job an upload gets.
fn apply_prepared(data: &mut LearnerData, subject_id: &str, items: Vec<Prepared>) -> WriteStats {
    let mut stats = WriteStats::default();
    let t = now();
    for it in items {
        let status = initial_status(&it);
        if let Some(d) = data
            .documents
            .iter_mut()
            .find(|d| d.canvas_ref == it.canvas_ref)
        {
            if d.hash == it.hash {
                d.canvas_version = it.version.clone();
                if d.subject_id.is_none() {
                    d.subject_id = Some(subject_id.to_string());
                }
                stats.unchanged += 1;
                continue;
            }
            d.title = it.title.clone();
            d.content = it.content.clone();
            d.url = it.url.clone();
            d.kind = it.kind.to_string();
            d.file_name = it.file_name.clone();
            d.mime = it.mime.clone();
            d.size = it.size;
            d.hash = it.hash.clone();
            d.doc_type = it.doc_type.clone();
            d.text_chars = it.content.chars().count();
            d.pages = it.pages;
            d.canvas_version = it.version.clone();
            d.processing_status = status.into();
            d.processing_note = it.note.clone();
            d.processed_at = None;
            d.updated_at = t;
            *stats.updated.entry(it.kind).or_default() += 1;
            continue;
        }
        if let Some(d) = data
            .documents
            .iter_mut()
            .find(|d| !d.hash.is_empty() && d.hash == it.hash)
        {
            // The same bytes are already in the library (often the student's own upload).
            if d.canvas_ref.is_empty() {
                d.canvas_ref = it.canvas_ref.clone();
                d.canvas_version = it.version.clone();
            }
            stats.unchanged += 1;
            continue;
        }
        if it.kind == "file" && it.content.trim().is_empty() {
            stats.no_text += 1;
        }
        if stats.titles.len() < 8 {
            stats.titles.push(it.title.clone());
        }
        *stats.new.entry(it.kind).or_default() += 1;
        data.documents.push(Document {
            id: new_id("doc"),
            subject_id: Some(subject_id.to_string()),
            text_chars: it.content.chars().count(),
            title: it.title,
            content: it.content,
            url: it.url,
            kind: it.kind.to_string(),
            source: "canvas".into(),
            created_at: t,
            updated_at: t,
            source_kind: "canvas".into(),
            file_name: it.file_name,
            mime: it.mime,
            size: it.size,
            hash: it.hash,
            doc_type: it.doc_type,
            processing_status: status.into(),
            processing_note: it.note,
            pages: it.pages,
            canvas_ref: it.canvas_ref,
            canvas_version: it.version,
            ..Default::default()
        });
    }
    enqueue_pending_canvas_jobs(data);
    stats
}

/// Queues the document job for imported documents that still need reading, up to the
/// queue's capacity (a full queue would silently skip the job and strand the document;
/// whatever doesn't fit is queued by [`pump`] as the queue drains). Returns how many
/// Canvas documents are still pending.
fn enqueue_pending_canvas_jobs(data: &mut LearnerData) -> usize {
    let pending: Vec<Document> = data
        .documents
        .iter()
        .filter(|d| d.source == "canvas" && d.processing_status == "pending")
        .map(|d| Document {
            id: d.id.clone(),
            subject_id: d.subject_id.clone(),
            title: d.title.clone(),
            hash: d.hash.clone(),
            ..Default::default()
        })
        .collect();
    let mut active = data.jobs.iter().filter(|j| j.active()).count();
    for d in &pending {
        let has_job = data.jobs.iter().any(|j| {
            j.kind == JOB_DOCUMENT_PROCESS
                && j.active()
                && j.document_id.as_deref() == Some(d.id.as_str())
        });
        if has_job || active >= workspace::max_active_jobs() {
            continue;
        }
        worker::enqueue_document_job(data, d, "canvas");
        active += 1;
    }
    pending.len()
}

/// Gives up on imported documents whose job never ran: they keep their text, just without
/// the extra reading step.
fn settle_stuck_canvas_docs(data: &mut LearnerData) {
    let jobs: HashSet<String> = data
        .jobs
        .iter()
        .filter(|j| j.kind == JOB_DOCUMENT_PROCESS && j.active())
        .filter_map(|j| j.document_id.clone())
        .collect();
    for d in &mut data.documents {
        if d.source == "canvas" && d.processing_status == "pending" && !jobs.contains(&d.id) {
            d.processing_status = "ready".into();
            d.processing_note = "Imported from Canvas. The extra reading step didn't run; import the course again to retry.".into();
        }
    }
}

static PUMPING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

struct PumpGuard(String);

impl Drop for PumpGuard {
    fn drop(&mut self) {
        let mut set = PUMPING
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        set.remove(&self.0);
    }
}

/// Starts feeding imported documents through the background worker.
fn spawn_pump(st: Arc<AppState>, username: String) {
    tokio::spawn(async move { pump(st, username).await });
}

/// Imported documents are read by the document job, but the queue only holds a dozen
/// active jobs and the worker runs a few per pass. This keeps topping the queue up and
/// running the worker until every imported document has been read (one pump per student).
async fn pump(st: Arc<AppState>, username: String) {
    {
        let mut set = PUMPING
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !set.insert(username.clone()) {
            return; // the running pump re-checks for new documents as it goes
        }
    }
    let guard = PumpGuard(username.clone());
    let mut stalled = 0;
    for _ in 0..400 {
        let Ok(pending) = st
            .learners
            .update(&username, |d| Ok(enqueue_pending_canvas_jobs(d)))
        else {
            break;
        };
        if pending == 0 {
            break;
        }
        worker::run_user_now(st.clone(), &username).await;
        let after = st
            .learners
            .read(&username, |d| {
                d.documents
                    .iter()
                    .filter(|d| d.source == "canvas" && d.processing_status == "pending")
                    .count()
            })
            .unwrap_or(0);
        if after >= pending {
            stalled += 1;
            if stalled >= 6 {
                let _ = st.learners.update(&username, |d| {
                    settle_stuck_canvas_docs(d);
                    Ok(())
                });
                break;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        } else {
            stalled = 0;
        }
    }
    drop(guard);
    // Documents added while this pump was finishing.
    let left = st
        .learners
        .read(&username, |d| {
            d.documents
                .iter()
                .any(|d| d.source == "canvas" && d.processing_status == "pending")
        })
        .unwrap_or(false);
    if left {
        spawn_pump(st, username);
    }
}

// ---- import: subjects -----------------------------------------------------------------------------------

/// How well an existing subject's name fits a Canvas course: 100 exact, 70+ a good match.
fn subject_score(subject: &str, course: &Course) -> u32 {
    let s = instructure::compact_text(subject);
    if s.is_empty() {
        return 0;
    }
    let n = instructure::compact_text(&course.name);
    let c = instructure::compact_text(&course.code);
    if s == n || (!c.is_empty() && s == c) {
        return 100;
    }
    if s.chars().count() >= 4 && (n.contains(&s) || (!c.is_empty() && c.contains(&s))) {
        return 85;
    }
    if n.chars().count() >= 4 && s.contains(&n) {
        return 80;
    }
    instructure::name_match_score(subject, &course.name, &course.code, "")
}

/// The subject this course's material belongs to: the one it was imported into before,
/// else the best name/code match among the student's subjects, else a new subject.
/// Returns (subject id, name, created).
fn ensure_subject(
    data: &mut LearnerData,
    course: &Course,
) -> Result<(String, String, bool), String> {
    let prefix = format!("course:{}:", course.id);
    let used: Vec<String> = data
        .documents
        .iter()
        .filter(|d| d.canvas_ref.starts_with(&prefix))
        .filter_map(|d| d.subject_id.clone())
        .collect();
    for sid in &used {
        if let Some(s) = data.subjects.iter().find(|s| &s.id == sid && !s.archived) {
            return Ok((s.id.clone(), s.name.clone(), false));
        }
    }

    // A subject that already holds a different course's material only counts on an exact match.
    let claimed_elsewhere = |sid: &str, data: &LearnerData| {
        data.documents.iter().any(|d| {
            d.subject_id.as_deref() == Some(sid)
                && d.canvas_ref.starts_with("course:")
                && !d.canvas_ref.starts_with(&prefix)
        })
    };
    let mut best: Option<(u32, String, String)> = None;
    for s in data.subjects.iter().filter(|s| !s.archived) {
        let score = subject_score(&s.name, course);
        if score < 70 || (score < 100 && claimed_elsewhere(&s.id, data)) {
            continue;
        }
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, s.id.clone(), s.name.clone()));
        }
    }
    if let Some((_, id, name)) = best {
        return Ok((id, name, false));
    }

    let wanted = trunc(&course.name, 60);
    if let Some(s) = data
        .subjects
        .iter_mut()
        .find(|s| s.archived && s.name.eq_ignore_ascii_case(&wanted))
    {
        s.archived = false;
        return Ok((s.id.clone(), s.name.clone(), false));
    }
    if data.subjects.len() >= 24 {
        return Err(
            "Chalk already has 24 subjects. Archive one before importing another course.".into(),
        );
    }
    let taken =
        |n: &str, data: &LearnerData| data.subjects.iter().any(|s| s.name.eq_ignore_ascii_case(n));
    let mut name = wanted;
    if taken(&name, data) {
        let tag = if course.code.is_empty() {
            course.id.clone()
        } else {
            course.code.clone()
        };
        name = trunc(&format!("{} ({tag})", course.name), 60);
    }
    if taken(&name, data) {
        name = trunc(&format!("{} ({})", course.name, course.id), 60);
    }
    let description = {
        let code = if course.code.is_empty() {
            String::new()
        } else {
            format!(" {}", course.code)
        };
        let term = if course.term.is_empty() {
            String::new()
        } else {
            format!(" · {}", course.term)
        };
        format!("Canvas course{code}{term}")
    };
    let s = data.add_subject(&name, &description);
    data.add_memory(
        "core",
        MemoryItem {
            id: new_id("mem"),
            category: "academic".into(),
            title: format!("Studying {}", s.name),
            text: format!(
                "Added {} as a subject on {} from Canvas.",
                s.name,
                today_local()
            ),
            confidence: 0.85,
            provenance: vec![Provenance {
                source: "canvas".into(),
                reference: Some(course.id.clone()),
                note: None,
                at: now(),
            }],
            ..Default::default()
        },
    );
    Ok((s.id, s.name, true))
}

// ---- import: progress ---------------------------------------------------------------------------------

/// What `GET /api/canvas/import` reports.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgress {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub course_name: Option<String>,
    /// Materials handled so far, out of `total` found (skipped and unchanged ones count as handled).
    pub done: usize,
    pub total: usize,
    /// New or updated documents.
    pub imported: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    pub courses_done: usize,
    pub courses_total: usize,
}

type ProgressMap = Mutex<HashMap<String, ImportProgress>>;

fn progress_map() -> &'static ProgressMap {
    static MAP: OnceLock<ProgressMap> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn progress_update(username: &str, f: impl FnOnce(&mut ImportProgress)) {
    let mut map = progress_map().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = map.get_mut(username) {
        f(p);
        if p.done > p.total {
            p.total = p.done;
        }
        p.errors.truncate(20);
    }
}

pub fn progress_snapshot(username: &str) -> ImportProgress {
    progress_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(username)
        .cloned()
        .unwrap_or_default()
}

/// Marks an import as running for this student, or returns `None` when one already is.
/// The returned guard marks it finished when dropped, whatever happens to the task.
struct ImportGuard(String);

fn begin_import(username: &str) -> Option<ImportGuard> {
    let mut map = progress_map().lock().unwrap_or_else(|e| e.into_inner());
    if map.get(username).is_some_and(|p| p.running) {
        return None;
    }
    map.insert(
        username.to_string(),
        ImportProgress {
            running: true,
            started_at: Some(now()),
            ..Default::default()
        },
    );
    Some(ImportGuard(username.to_string()))
}

impl Drop for ImportGuard {
    fn drop(&mut self) {
        progress_update(&self.0, |p| {
            p.running = false;
            p.course_name = None;
            p.finished_at = Some(now());
            p.total = p.total.max(p.done);
        });
    }
}

// ---- import: planning ---------------------------------------------------------------------------------

/// Everything Canvas listed for one course, before any file is downloaded.
struct CoursePlan {
    course: Course,
    syllabus: String,
    modules: Vec<Module>,
    pages: Vec<PageInfo>,
    files: Vec<CanvasFile>,
    announcements: Vec<Announcement>,
    assignments: Vec<CourseAssignment>,
    /// Sections that failed (not just hidden).
    errors: Vec<String>,
    /// Plain remarks, for example that the teacher hid the Files tab.
    notes: Vec<String>,
}

impl CoursePlan {
    /// Upper bound on the materials this course can bring in (for the progress bar).
    fn item_estimate(&self) -> usize {
        usize::from(!self.syllabus.trim().is_empty())
            + usize::from(!self.modules.is_empty())
            + self.pages.len()
            + self.files.len()
            + self.announcements.len()
            + self
                .assignments
                .iter()
                .filter(|a| !a.text.trim().is_empty())
                .count()
    }
}

async fn plan_course(canvas: &Canvas, course: &Course) -> CoursePlan {
    let id = course.id.as_str();
    let (syllabus, modules, pages, files, announcements, assignments) = tokio::join!(
        canvas.syllabus(id),
        canvas.modules(id),
        canvas.pages(id),
        canvas.files(id),
        canvas.announcements(id, 240),
        canvas.assignments(id)
    );
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    fn take<T: Default>(
        r: Result<T, instructure::CanvasError>,
        what: &str,
        errors: &mut Vec<String>,
        notes: &mut Vec<String>,
    ) -> T {
        match r {
            Ok(v) => v,
            Err(e) if e.is_unavailable() => {
                notes.push(format!("{what} aren't visible to students in this course."));
                T::default()
            }
            Err(e) => {
                errors.push(format!("{what}: {e}"));
                T::default()
            }
        }
    }
    CoursePlan {
        course: course.clone(),
        syllabus: take(syllabus, "The syllabus", &mut errors, &mut notes),
        modules: take(modules, "Modules", &mut errors, &mut notes),
        pages: take(pages, "Pages", &mut errors, &mut notes),
        files: take(files, "Files", &mut errors, &mut notes),
        announcements: take(announcements, "Announcements", &mut errors, &mut notes),
        assignments: take(assignments, "Assignments", &mut errors, &mut notes),
        errors,
        notes,
    }
}

enum Work {
    Page(PageInfo),
    File(CanvasFile),
}

#[derive(Default)]
struct Collected {
    /// Material already in hand (syllabus, outline, announcements, assignments).
    ready: Vec<Prepared>,
    /// Pages and files still to fetch.
    fetch: Vec<Work>,
    unchanged: usize,
    skipped: BTreeMap<String, usize>,
    /// Items not attempted because of the per-call limits.
    left_over: usize,
}

fn modules_outline(course: &Course, modules: &[Module]) -> String {
    let mut s = format!("Modules in {}\n", course.name);
    for m in modules {
        s.push_str(&format!("\n{}\n", m.name));
        for i in &m.items {
            let indent = "  ".repeat(i.indent as usize + 1);
            if i.kind == "header" {
                s.push_str(&format!("{indent}{}\n", i.title));
            } else {
                s.push_str(&format!("{indent}- {} ({})\n", i.title, i.kind));
            }
        }
    }
    s
}

/// Decides what to import: what is already known to be current is counted as unchanged,
/// what can't be read is counted as skipped (with the reason), and the rest is split into
/// material in hand and pages/files to fetch (newest first, within the per-call limits).
fn build_work(
    canvas: &Canvas,
    plan: &CoursePlan,
    existing: &HashMap<String, (String, String)>,
) -> Collected {
    let course = &plan.course;
    let cid = course.id.as_str();
    let mut out = Collected::default();

    if !plan.syllabus.trim().is_empty() {
        out.ready.push(text_item(
            format!("course:{cid}:syllabus"),
            String::new(),
            "syllabus",
            &format!("Syllabus: {}", course.name),
            plan.syllabus.clone(),
            Some(canvas.course_url(cid, "assignments/syllabus")),
        ));
    }
    if !plan.modules.is_empty() {
        out.ready.push(text_item(
            format!("course:{cid}:modules"),
            String::new(),
            "modules",
            &format!("Course modules: {}", course.name),
            modules_outline(course, &plan.modules),
            Some(canvas.course_url(cid, "modules")),
        ));
    }
    for a in &plan.announcements {
        let body = format!(
            "Posted {}\n\n{}",
            a.posted_at.chars().take(10).collect::<String>(),
            a.text
        );
        out.ready.push(text_item(
            format!("course:{cid}:announcement:{}", a.id),
            String::new(),
            "announcement",
            &format!("Announcement: {}", a.title),
            body,
            Some(a.html_url.clone()).filter(|u| !u.is_empty()),
        ));
    }
    for a in plan
        .assignments
        .iter()
        .filter(|a| !a.text.trim().is_empty())
    {
        out.ready.push(text_item(
            format!("course:{cid}:assignment:{}", a.id),
            a.updated_at.clone(),
            "assignment",
            &format!("Assignment instructions: {}", a.name),
            assignment_text(a),
            Some(a.html_url.clone()).filter(|u| !u.is_empty()),
        ));
    }

    // Pages: fetched only when new or changed.
    let mut pages: Vec<&PageInfo> = Vec::new();
    for p in &plan.pages {
        let key = format!(
            "course:{cid}:page:{}",
            if p.page_id.is_empty() {
                &p.slug
            } else {
                &p.page_id
            }
        );
        match existing.get(&key) {
            Some((version, hash))
                if !p.updated_at.is_empty() && *version == p.updated_at && !hash.is_empty() =>
            {
                out.unchanged += 1
            }
            _ => pages.push(p),
        }
    }
    pages.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    if pages.len() > MAX_PAGES_PER_CALL {
        out.left_over += pages.len() - MAX_PAGES_PER_CALL;
        pages.truncate(MAX_PAGES_PER_CALL);
    }
    out.fetch.extend(pages.into_iter().cloned().map(Work::Page));

    // Files: readable, small enough, not locked, and new or changed; newest first.
    let mut files: Vec<&CanvasFile> = Vec::new();
    for f in &plan.files {
        if f.locked {
            *out.skipped
                .entry("locked or hidden files".into())
                .or_default() += 1;
            continue;
        }
        if let Err(reason) = classify_file(&f.file_name, &f.content_type) {
            *out.skipped.entry(reason.to_string()).or_default() += 1;
            continue;
        }
        if f.size > instructure::MAX_DOWNLOAD_BYTES {
            *out.skipped
                .entry(format!(
                    "files over {}",
                    human_size(instructure::MAX_DOWNLOAD_BYTES)
                ))
                .or_default() += 1;
            continue;
        }
        let key = format!("course:{cid}:file:{}", f.id);
        match existing.get(&key) {
            Some((version, hash))
                if !f.updated_at.is_empty() && *version == file_version(f) && !hash.is_empty() =>
            {
                out.unchanged += 1
            }
            _ => files.push(f),
        }
    }
    files.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    if files.len() > MAX_FILES_PER_CALL {
        out.left_over += files.len() - MAX_FILES_PER_CALL;
        files.truncate(MAX_FILES_PER_CALL);
    }
    out.fetch.extend(files.into_iter().cloned().map(Work::File));
    out
}

enum Fetched {
    Item(Box<Prepared>),
    Skipped(String),
    Failed(String),
}

async fn fetch_work(canvas: Canvas, course_id: String, work: Work, deadline: Instant) -> Fetched {
    match work {
        Work::Page(info) => {
            let left = deadline.saturating_duration_since(Instant::now());
            let res = tokio::time::timeout(
                left.min(Duration::from_secs(30)),
                canvas.page(&course_id, &info.slug),
            )
            .await;
            match res {
                Err(_) => {
                    Fetched::Failed(format!("Page “{}” took too long.", trunc(&info.title, 50)))
                }
                Ok(Err(e)) => Fetched::Failed(format!("Page “{}”: {e}", trunc(&info.title, 50))),
                Ok(Ok(page)) if page.text.trim().is_empty() => {
                    Fetched::Skipped("empty pages".into())
                }
                Ok(Ok(page)) => {
                    let key = if page.info.page_id.is_empty() {
                        page.info.slug.clone()
                    } else {
                        page.info.page_id.clone()
                    };
                    let url = Some(page.info.html_url.clone())
                        .filter(|u| !u.is_empty())
                        .or_else(|| {
                            Some(
                                canvas.course_url(&course_id, &format!("pages/{}", page.info.slug)),
                            )
                        });
                    Fetched::Item(Box::new(text_item(
                        format!("course:{course_id}:page:{key}"),
                        page.info.updated_at.clone(),
                        "page",
                        &page.info.title,
                        page.text,
                        url,
                    )))
                }
            }
        }
        Work::File(file) => match fetch_file_text(&canvas, &file, Some(deadline)).await {
            Ok(ft) => Fetched::Item(Box::new(file_item(&course_id, &file, ft))),
            Err(msg) => Fetched::Failed(format!("{}: {msg}", trunc(&file.name, 50))),
        },
    }
}

// ---- import: running ------------------------------------------------------------------------------------

/// What one course's import did.
#[derive(Debug, Default)]
pub struct CourseReport {
    course_name: String,
    subject_id: String,
    subject_name: String,
    subject_created: bool,
    new_by_kind: BTreeMap<&'static str, usize>,
    updated_by_kind: BTreeMap<&'static str, usize>,
    unchanged: usize,
    no_text: usize,
    skipped: BTreeMap<String, usize>,
    notes: Vec<String>,
    errors: Vec<String>,
    left_over: usize,
    titles: Vec<String>,
}

impl CourseReport {
    fn changed(&self) -> usize {
        self.new_by_kind.values().sum::<usize>() + self.updated_by_kind.values().sum::<usize>()
    }
    fn skipped_total(&self) -> usize {
        self.skipped.values().sum()
    }
    fn changed_by_kind(&self) -> BTreeMap<&'static str, usize> {
        let mut m = self.new_by_kind.clone();
        for (k, v) in &self.updated_by_kind {
            *m.entry(k).or_default() += v;
        }
        m
    }
}

#[derive(Clone, Copy)]
struct Budget {
    per_course: Duration,
    total: Duration,
}

/// Imports the given courses: lists everything first (so progress has a total), then files
/// each course's material into the library, then starts the background reading of it.
async fn import_courses(
    st: &Arc<AppState>,
    username: &str,
    canvas: &Canvas,
    courses: Vec<Course>,
    budget: Budget,
) -> Vec<CourseReport> {
    let total_deadline = Instant::now() + budget.total;
    progress_update(username, |p| p.courses_total = courses.len());

    let mut plans = Vec::new();
    for c in courses {
        progress_update(username, |p| p.course_name = Some(c.name.clone()));
        let plan = plan_course(canvas, &c).await;
        progress_update(username, |p| p.total += plan.item_estimate());
        plans.push(plan);
    }

    let mut reports = Vec::new();
    for plan in plans {
        let name = plan.course.name.clone();
        progress_update(username, |p| p.course_name = Some(name));
        let deadline = (Instant::now() + budget.per_course).min(total_deadline);
        let report = import_one(st, username, canvas, plan, deadline).await;
        progress_update(username, |p| {
            p.courses_done += 1;
            p.errors.extend(
                report
                    .errors
                    .iter()
                    .map(|e| format!("{}: {e}", report.course_name)),
            );
        });
        reports.push(report);
    }
    spawn_pump(st.clone(), username.to_string());
    reports
}

async fn import_one(
    st: &Arc<AppState>,
    username: &str,
    canvas: &Canvas,
    plan: CoursePlan,
    deadline: Instant,
) -> CourseReport {
    let course = plan.course.clone();
    let mut report = CourseReport {
        course_name: course.name.clone(),
        notes: plan.notes.clone(),
        errors: plan.errors.clone(),
        ..Default::default()
    };

    // Subject, and what's already imported for this course.
    let prep = st.learners.update(username, |data| {
        let (sid, name, created) = ensure_subject(data, &course)?;
        let prefix = format!("course:{}:", course.id);
        let existing: HashMap<String, (String, String)> = data
            .documents
            .iter()
            .filter(|d| d.canvas_ref.starts_with(&prefix))
            .map(|d| {
                (
                    d.canvas_ref.clone(),
                    (d.canvas_version.clone(), d.hash.clone()),
                )
            })
            .collect();
        Ok((sid, name, created, existing))
    });
    let (subject_id, subject_name, created, existing) = match prep {
        Ok(v) => v,
        Err(e) => {
            report
                .errors
                .push(e.trim_start_matches("storage: ").to_string());
            return report;
        }
    };
    report.subject_id = subject_id.clone();
    report.subject_name = subject_name;
    report.subject_created = created;
    let first_import = existing.is_empty();

    let collected = build_work(canvas, &plan, &existing);
    report.unchanged += collected.unchanged;
    report.left_over += collected.left_over;
    let skipped_now: usize = collected.skipped.values().sum();
    for (k, v) in collected.skipped {
        *report.skipped.entry(k).or_default() += v;
    }
    progress_update(username, |p| {
        p.done += collected.unchanged + skipped_now;
        p.unchanged += collected.unchanged;
        p.skipped += skipped_now;
    });

    // Material already in hand goes in first, so something useful lands even if time runs out.
    flush(st, username, &subject_id, collected.ready, &mut report);

    // Pages and files, a few at a time.
    let mut set: JoinSet<Fetched> = JoinSet::new();
    let mut queue = collected.fetch.into_iter();
    let mut buffer: Vec<Prepared> = Vec::new();
    loop {
        while set.len() < FETCH_CONCURRENCY && Instant::now() < deadline {
            let Some(work) = queue.next() else { break };
            let (canvas, cid) = (canvas.clone(), course.id.clone());
            set.spawn(async move { fetch_work(canvas, cid, work, deadline).await });
        }
        let Some(joined) = set.join_next().await else {
            break;
        };
        match joined {
            Ok(Fetched::Item(p)) => buffer.push(*p),
            Ok(Fetched::Skipped(reason)) => {
                *report.skipped.entry(reason).or_default() += 1;
                progress_update(username, |p| {
                    p.done += 1;
                    p.skipped += 1;
                });
            }
            Ok(Fetched::Failed(msg)) => {
                if report.errors.len() < 6 {
                    report.errors.push(msg);
                }
                progress_update(username, |p| {
                    p.done += 1;
                    p.skipped += 1;
                });
            }
            Err(_) => {
                report
                    .errors
                    .push("A download stopped unexpectedly.".to_string());
                progress_update(username, |p| p.done += 1);
            }
        }
        if buffer.len() >= FLUSH_EVERY {
            flush(
                st,
                username,
                &subject_id,
                std::mem::take(&mut buffer),
                &mut report,
            );
        }
    }
    flush(st, username, &subject_id, buffer, &mut report);
    report.left_over += queue.count();

    // Tell the tutor the material exists.
    let total_for_course = st
        .learners
        .read(username, |d| {
            d.documents
                .iter()
                .filter(|d| d.canvas_ref.starts_with(&format!("course:{}:", course.id)))
                .count()
        })
        .unwrap_or(0);
    if report.changed() > 0 {
        let sid = subject_id.clone();
        let course = course.clone();
        let _ = st.learners.update(username, |data| {
            record_import(data, &sid, &course, total_for_course, first_import);
            Ok(())
        });
    }
    report
}

/// Writes a batch of prepared documents and folds the result into the report and progress.
fn flush(
    st: &Arc<AppState>,
    username: &str,
    subject_id: &str,
    items: Vec<Prepared>,
    report: &mut CourseReport,
) {
    if items.is_empty() {
        return;
    }
    let count = items.len();
    match st
        .learners
        .update(username, |data| Ok(apply_prepared(data, subject_id, items)))
    {
        Ok(stats) => {
            let changed: usize =
                stats.new.values().sum::<usize>() + stats.updated.values().sum::<usize>();
            for (k, v) in stats.new {
                *report.new_by_kind.entry(k).or_default() += v;
            }
            for (k, v) in stats.updated {
                *report.updated_by_kind.entry(k).or_default() += v;
            }
            report.unchanged += stats.unchanged;
            report.no_text += stats.no_text;
            report.titles.extend(stats.titles);
            report.titles.truncate(8);
            progress_update(username, |p| {
                p.done += count;
                p.imported += changed;
                p.unchanged += stats.unchanged;
            });
        }
        Err(e) => {
            report.errors.push(format!(
                "Couldn't save to your library: {}",
                e.trim_start_matches("storage: ")
            ));
            progress_update(username, |p| p.done += count);
        }
    }
}

/// The subject-memory item and tutor-context note that tell the tutor the material exists.
fn record_import(
    data: &mut LearnerData,
    subject_id: &str,
    course: &Course,
    total: usize,
    first_import: bool,
) {
    let date = today_local();
    if first_import {
        data.add_memory(
            "subject",
            MemoryItem {
                id: new_id("mem"),
                category: "resource".into(),
                title: "Canvas materials imported".into(),
                text: format!(
                    "Imported {total} materials from Canvas ({}) on {date}.",
                    course.name
                ),
                subject_id: Some(subject_id.to_string()),
                confidence: 0.8,
                provenance: vec![Provenance {
                    source: "canvas".into(),
                    reference: Some(course.id.clone()),
                    note: None,
                    at: now(),
                }],
                ..Default::default()
            },
        );
    }
    worker::add_tutor_context(
        data,
        subject_id,
        "material",
        &format!("Canvas materials for {}", course.name),
        &format!(
            "{total} course materials from Canvas are in the library (synced {date}): syllabus, modules, pages, files, announcements and assignment instructions. Search the documents for details."
        ),
        "canvas",
        &format!("canvas_import:{}", course.id),
        0.8,
    );
}

// ---- canvas_import_course (tool) -----------------------------------------------------------------------

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn join_and(parts: Vec<String>) -> String {
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        n => format!("{} and {}", parts[..n - 1].join(", "), parts[n - 1]),
    }
}

/// "12 files, 5 pages and the syllabus" (long) or "12 files · 5 pages · syllabus" (short).
fn describe_kinds(by_kind: &BTreeMap<&'static str, usize>, long: bool) -> Vec<String> {
    let mut parts = Vec::new();
    for (kind, word) in [
        ("file", "file"),
        ("page", "page"),
        ("announcement", "announcement"),
        ("assignment", "assignment"),
    ] {
        if let Some(&n) = by_kind.get(kind).filter(|n| **n > 0) {
            parts.push(plural(n, word));
        }
    }
    if by_kind.get("syllabus").is_some_and(|n| *n > 0) {
        parts.push(if long {
            "the syllabus".into()
        } else {
            "syllabus".into()
        });
    }
    if by_kind.get("modules").is_some_and(|n| *n > 0) {
        parts.push(if long {
            "the module outline".into()
        } else {
            "modules".into()
        });
    }
    parts
}

fn report_outcome(r: &CourseReport) -> ToolOutcome {
    let changed = r.changed();
    if changed == 0 && r.unchanged == 0 && r.skipped_total() == 0 && !r.errors.is_empty() {
        return ToolOutcome::err(format!(
            "Couldn't import {}: {}",
            r.course_name,
            r.errors.join(" ")
        ));
    }
    let new_total: usize = r.new_by_kind.values().sum();
    let updated_total: usize = r.updated_by_kind.values().sum();
    let by_kind = r.changed_by_kind();

    let summary = if changed > 0 {
        format!(
            "Imported {} from {}",
            join_and(describe_kinds(&by_kind, true)),
            r.course_name
        )
    } else if r.unchanged > 0 {
        format!(
            "{} is already up to date ({} already imported)",
            r.course_name, r.unchanged
        )
    } else {
        format!("Nothing to import from {}", r.course_name)
    };

    let mut d = format!(
        "{new_total} new, {updated_total} updated, {} unchanged. Filed under the subject “{}”{}.\n",
        r.unchanged,
        r.subject_name,
        if r.subject_created {
            " (created for this course)"
        } else {
            ""
        }
    );
    if r.skipped_total() > 0 {
        let parts: Vec<String> = r
            .skipped
            .iter()
            .map(|(reason, n)| format!("{n} {reason}"))
            .collect();
        d.push_str(&format!("Not imported: {}.\n", parts.join(", ")));
    }
    if r.no_text > 0 {
        d.push_str(&format!(
            "{} had no readable text (scans?), so they were kept without text.\n",
            plural(r.no_text, "file")
        ));
    }
    for n in &r.notes {
        d.push_str(&format!("{n}\n"));
    }
    if !r.errors.is_empty() {
        let shown: Vec<&str> = r.errors.iter().take(3).map(String::as_str).collect();
        d.push_str(&format!("Problems: {}\n", shown.join(" | ")));
    }
    if r.left_over > 0 {
        d.push_str(&format!(
            "{} more weren't reached (time or per-call limit). Run canvas_import_course again to continue; finished items are skipped.\n",
            r.left_over
        ));
    }
    if changed > 0 {
        d.push_str("Chalk is now reading the new material in the background (dates, requirements, tutor context, study sets). Say what was imported; don't claim flashcards exist yet.\n");
        if !r.titles.is_empty() {
            let titles: Vec<String> = r
                .titles
                .iter()
                .map(|t| format!("“{}”", trunc(t, 50)))
                .collect();
            d.push_str(&format!("{DATA_LABEL} new items: {}\n", titles.join(", ")));
        }
    }

    let subtitle = if changed > 0 {
        describe_kinds(&by_kind, false).join(" · ")
    } else {
        format!("{} unchanged", plural(r.unchanged, "material"))
    };
    ToolOutcome::ok(summary, d.trim_end().to_string())
        .with_artifact(
            "course",
            &r.subject_id,
            &r.course_name,
            &subtitle,
            Some(&r.subject_id),
        )
        .refresh("library")
}

async fn import_course_tool(ctx: &ToolContext, args: &Value) -> ToolOutcome {
    let canvas = match canvas_of(ctx) {
        Ok(c) => c.clone(),
        Err(e) => return e,
    };
    // "Import all my classes": every active course in one go.
    let wanted = arg(args, "course").to_lowercase();
    if matches!(
        wanted.as_str(),
        "all" | "everything" | "all courses" | "all classes" | "all my classes" | "all my courses"
    ) {
        return import_all_tool(ctx, canvas).await;
    }
    let course = match resolve_course(ctx, &canvas, &arg(args, "course")).await {
        Ok(c) => c,
        Err(e) => return e,
    };
    let Some(guard) = begin_import(&ctx.username) else {
        let p = progress_snapshot(&ctx.username);
        return ToolOutcome::err(format!(
            "A Canvas import is already running{} ({} of {} items). Wait for it to finish.",
            p.course_name
                .map(|n| format!(" for {n}"))
                .unwrap_or_default(),
            p.done,
            p.total
        ));
    };
    // Run detached: if the chat is closed mid-import the import still finishes cleanly.
    let (st, username) = (ctx.st.clone(), ctx.username.clone());
    let handle = tokio::spawn(async move {
        let _guard = guard;
        let budget = Budget {
            per_course: TOOL_BUDGET,
            total: TOOL_BUDGET,
        };
        import_courses(&st, &username, &canvas, vec![course], budget).await
    });
    match handle.await {
        Ok(mut reports) if !reports.is_empty() => report_outcome(&reports.remove(0)),
        _ => ToolOutcome::err("The import stopped unexpectedly. Try again."),
    }
}

/// Imports every active course (used for "pull in all my classes").
async fn import_all_tool(ctx: &ToolContext, canvas: Canvas) -> ToolOutcome {
    let courses = match canvas.courses().await {
        Ok(c) => c,
        Err(e) => return canvas_err(e),
    };
    if courses.is_empty() {
        return ToolOutcome::err("This student has no active Canvas courses.");
    }
    let Some(guard) = begin_import(&ctx.username) else {
        return ToolOutcome::err("A Canvas import is already running. Wait for it to finish.");
    };
    let (st, username) = (ctx.st.clone(), ctx.username.clone());
    let handle = tokio::spawn(async move {
        let _guard = guard;
        let budget = Budget {
            per_course: TOOL_BUDGET,
            total: TOOL_BUDGET * 2,
        };
        import_courses(&st, &username, &canvas, courses, budget).await
    });
    let Ok(reports) = handle.await else {
        return ToolOutcome::err("The import stopped unexpectedly. Try again.");
    };
    let mut ok = 0;
    let mut summaries = Vec::new();
    let mut detail = String::new();
    let mut out_ui: Vec<ToolOutcome> = Vec::new();
    for r in &reports {
        let o = report_outcome(r);
        if o.ok {
            ok += 1;
        }
        summaries.push(o.summary.clone());
        detail.push_str(&format!("{}\n", o.model));
        out_ui.push(o);
    }
    let summary = format!(
        "Imported materials from {} of {} classes",
        ok,
        reports.len()
    );
    let mut result =
        ToolOutcome::ok(summary, format!("{}\n{detail}", summaries.join("\n"))).refresh("library");
    // Keep each class's outcome card.
    for o in out_ui {
        for ev in o.ui {
            if ev["type"] == "artifact" {
                result.ui.push(ev);
            }
        }
    }
    result
}

// ---- REST ---------------------------------------------------------------------------------------------

fn error_response(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

fn client_for(user: &store::User) -> Result<Canvas, Response> {
    let Some(cfg) = &user.canvas else {
        return Err(error_response(
            StatusCode::CONFLICT,
            "Canvas isn't connected yet.",
        ));
    };
    Canvas::new(&cfg.base_url, &cfg.token)
        .map_err(|e| error_response(StatusCode::BAD_GATEWAY, e.to_string()))
}

/// `GET /api/canvas/courses` → `[{id,name,code,term,imported,importedAt?,items?,subjectId?}]`.
pub async fn api_courses(st: &Arc<AppState>, user: &store::User) -> Response {
    let canvas = match client_for(user) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let courses = match canvas.courses().await {
        Ok(c) => c,
        Err(e) => return error_response(StatusCode::BAD_GATEWAY, e.to_string()),
    };
    let info = st
        .learners
        .read(&user.username, imported_info)
        .unwrap_or_default();
    let list: Vec<Value> = courses
        .iter()
        .map(|c| {
            let mut o = json!({ "id": c.id, "name": c.name, "code": c.code, "term": c.term, "imported": info.contains_key(&c.id) });
            if let Some(i) = info.get(&c.id) {
                o["importedAt"] = json!(i.last_at);
                o["items"] = json!(i.items);
                o["subjectId"] = json!(i.subject_id);
            }
            o
        })
        .collect();
    Json(Value::Array(list)).into_response()
}

/// `POST /api/canvas/import {courseId?}`: starts the import in the background and returns
/// `{started:true}`; progress is at `GET /api/canvas/import`. No `courseId` = every active course.
pub async fn api_import_start(st: Arc<AppState>, user: store::User, body: &[u8]) -> Response {
    let canvas = match client_for(&user) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let requested: Option<String> = serde_json::from_slice::<Value>(body).ok().and_then(|v| {
        let id = v.get("courseId").or_else(|| v.get("course_id"))?;
        match id {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    });
    let Some(guard) = begin_import(&user.username) else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "started": false, "running": true, "error": "An import is already running." })),
        )
            .into_response();
    };
    let courses = match canvas.courses().await {
        Ok(c) => c,
        Err(e) => {
            progress_update(&user.username, |p| p.errors.push(e.to_string()));
            return error_response(StatusCode::BAD_GATEWAY, e.to_string());
        }
    };
    let selected: Vec<Course> = match &requested {
        Some(q) => match courses.iter().find(|c| &c.id == q) {
            Some(c) => vec![c.clone()],
            None => match instructure::match_course(&courses, q) {
                CourseMatch::One(c) => vec![c.clone()],
                _ => {
                    progress_update(&user.username, |p| {
                        p.errors
                            .push("That course isn't one of your active Canvas courses.".into())
                    });
                    return error_response(
                        StatusCode::NOT_FOUND,
                        "That course isn't one of your active Canvas courses.",
                    );
                }
            },
        },
        None => courses,
    };
    if selected.is_empty() {
        progress_update(&user.username, |p| {
            p.errors.push("No active Canvas courses to import.".into())
        });
        return error_response(StatusCode::NOT_FOUND, "No active Canvas courses to import.");
    }
    let total_courses = selected.len();
    let username = user.username.clone();
    tokio::spawn(async move {
        let _guard = guard;
        let budget = Budget {
            per_course: BACKGROUND_COURSE_BUDGET,
            total: BACKGROUND_TOTAL_BUDGET,
        };
        import_courses(&st, &username, &canvas, selected, budget).await;
    });
    Json(json!({ "started": true, "courses": total_courses })).into_response()
}

/// `GET /api/canvas/import` → `{running, courseName?, done, total, imported, unchanged, skipped, errors, finishedAt?}`.
pub fn api_import_status(username: &str) -> Response {
    Json(progress_snapshot(username)).into_response()
}

#[cfg(test)]
#[path = "instructure_tools_tests.rs"]
mod tests;
