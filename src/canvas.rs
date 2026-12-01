//! Read-only Canvas LMS client.
//!
//! This module can only ever *read* from Canvas: the single private `get`
//! function is the only code path that touches the network, and it only issues
//! HTTP GET requests. There is deliberately no helper for POST/PUT/DELETE, so
//! nothing built on top of this module (including the chat agent's tools) can
//! modify a user's Canvas data.
//!
//! Note: a classic Canvas personal access token carries the *full* permissions
//! of the user who made it, and Canvas can't make one read-only. Read-only
//! behaviour is therefore enforced here, in Chalk's code, not by the token.

use std::{fmt, time::Duration};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};
use reqwest::{Client, StatusCode, Url, header};
use serde::Serialize;
use serde_json::Value;

/// Hard stop on pagination so a misbehaving server can't make us loop forever.
const MAX_PAGES: usize = 15;

#[derive(Debug)]
pub struct CanvasError(pub String);

impl fmt::Display for CanvasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<reqwest::Error> for CanvasError {
    fn from(e: reqwest::Error) -> Self {
        // reqwest errors can embed the request URL; that's fine (no token in URLs),
        // but strip it anyway to keep messages short and readable.
        CanvasError(format!("Couldn't reach Canvas: {}", e.without_url()))
    }
}

/// One Canvas to-do item (assignment, quiz or graded discussion) with a due date.
#[derive(Serialize, Clone, Debug)]
pub struct Assignment {
    pub course: String,
    pub title: String,
    /// "assignment", "quiz" or "discussion"
    pub kind: &'static str,
    /// RFC 3339, UTC
    pub due_at: String,
    pub points: Option<f64>,
    /// "submitted", "graded", "missing", "late", "excused" or "not submitted"
    pub status: &'static str,
    /// Absolute link to open it in Canvas, if known.
    pub url: Option<String>,
}

#[derive(Clone)]
pub struct Canvas {
    http: Client,
    /// `https://school.instructure.com` (origin only, no trailing slash).
    base: Url,
    token: String,
}

/// Normalises whatever the user typed ("school.instructure.com/", "https://…/courses")
/// into a bare `https://host[:port]` origin, rejecting anything that could point the
/// server at an internal service.
pub fn normalize_base_url(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Enter your school's Canvas address, e.g. https://school.instructure.com".into());
    }
    let with_scheme = if raw.contains("://") { raw.to_string() } else { format!("https://{raw}") };
    let url = Url::parse(&with_scheme).map_err(|_| "That doesn't look like a valid web address.".to_string())?;

    if url.scheme() != "https" {
        return Err("The Canvas address must start with https://".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the username/password out of the Canvas address.".into());
    }
    let host = url.host_str().ok_or_else(|| "That address has no hostname.".to_string())?;
    let lower = host.to_ascii_lowercase();
    // Canvas is always served from a real DNS name. Refusing IP literals and
    // local names keeps this from being used to poke at the host's own network.
    let looks_local = lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || !lower.contains('.')
        || lower.parse::<std::net::IpAddr>().is_ok()
        || lower.starts_with('[');
    if looks_local {
        return Err("Use your school's public Canvas address (like school.instructure.com).".into());
    }

    let mut origin = format!("https://{lower}");
    if let Some(port) = url.port() {
        origin.push_str(&format!(":{port}"));
    }
    Ok(origin)
}

impl Canvas {
    pub fn new(base_url: &str, token: &str) -> Result<Self, CanvasError> {
        let base = Url::parse(base_url).map_err(|_| CanvasError("Saved Canvas address is invalid.".into()))?;
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(25))
            // Never follow redirects: they could carry the bearer token somewhere else.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("chalk-readonly")
            .build()
            .map_err(|e| CanvasError(format!("HTTP client error: {e}")))?;
        Ok(Self { http, base, token: token.trim().to_string() })
    }

    /// The only network primitive in this module. GET only.
    async fn get(&self, url: Url) -> Result<(Value, Option<Url>), CanvasError> {
        // Defence in depth: only ever send the token to the configured Canvas origin.
        if url.origin() != self.base.origin() {
            return Err(CanvasError("Refusing to follow a link to a different host.".into()));
        }
        let resp = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "application/json+canvas-string-ids, application/json")
            .send()
            .await?;

        let status = resp.status();
        if !status.is_success() {
            return Err(CanvasError(match status {
                StatusCode::UNAUTHORIZED => {
                    "Canvas rejected the access token (it may be wrong, expired or revoked).".into()
                }
                StatusCode::FORBIDDEN => "Canvas says this token isn't allowed to read that.".into(),
                StatusCode::NOT_FOUND => "Canvas doesn't have that endpoint — check the Canvas address.".into(),
                s if s.is_redirection() => {
                    "Canvas redirected the request — check the Canvas address (use the exact one you log in at).".into()
                }
                s => format!("Canvas returned an error ({s})."),
            }));
        }

        let next = resp
            .headers()
            .get_all(header::LINK)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(next_link)
            .and_then(|u| Url::parse(&u).ok());
        let body: Value = resp
            .json()
            .await
            .map_err(|_| CanvasError("Canvas sent a reply that wasn't JSON — check the Canvas address.".into()))?;
        Ok((body, next))
    }

    /// Confirms the address + token work; returns the Canvas user's display name.
    pub async fn whoami(&self) -> Result<String, CanvasError> {
        let url = self.base.join("/api/v1/users/self").map_err(|e| CanvasError(e.to_string()))?;
        let (v, _) = self.get(url).await?;
        Ok(v["name"].as_str().or(v["short_name"].as_str()).unwrap_or("Canvas user").to_string())
    }

    /// Everything with a due date in the given local calendar month, soonest first.
    pub async fn assignments_in_month(&self, year: i32, month: u32) -> Result<Vec<Assignment>, CanvasError> {
        let (start, end) = month_bounds(year, month).ok_or_else(|| CanvasError("That isn't a valid month.".into()))?;

        let mut url = self.base.join("/api/v1/planner/items").map_err(|e| CanvasError(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("start_date", &start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .append_pair("end_date", &end.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .append_pair("per_page", "100");

        let mut out: Vec<Assignment> = Vec::new();
        let mut next = Some(url);
        let mut pages = 0;
        while let Some(u) = next.take() {
            pages += 1;
            if pages > MAX_PAGES {
                break;
            }
            let (body, n) = self.get(u).await?;
            next = n;
            if let Some(items) = body.as_array() {
                for item in items {
                    if let Some(a) = parse_item(item, &self.base) {
                        let due = DateTime::parse_from_rfc3339(&a.due_at).map(|d| d.with_timezone(&Utc)).ok();
                        // Planner's date filter is loose around the edges; enforce the window ourselves.
                        if due.is_some_and(|d| d >= start && d < end) {
                            out.push(a);
                        }
                    }
                }
            }
        }

        out.sort_by(|a, b| a.due_at.cmp(&b.due_at).then_with(|| a.title.cmp(&b.title)));
        out.dedup_by(|a, b| a.due_at == b.due_at && a.title == b.title && a.course == b.course);
        Ok(out)
    }
}

/// Local-calendar month → [start, end) in UTC.
pub fn month_bounds(year: i32, month: u32) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next_first = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    let to_utc = |d: NaiveDate| {
        Local
            .from_local_datetime(&d.and_hms_opt(0, 0, 0)?)
            .earliest()
            .map(|t| t.with_timezone(&Utc))
    };
    Some((to_utc(first)?, to_utc(next_first)?))
}

/// Parses "YYYY-MM" (or "YYYY-MM-DD"); `None` means the current month.
pub fn parse_month(arg: Option<&str>) -> Result<(i32, u32), String> {
    let Some(s) = arg.map(str::trim).filter(|s| !s.is_empty()) else {
        let now = Local::now();
        return Ok((now.year(), now.month()));
    };
    let mut parts = s.split('-');
    let y = parts.next().and_then(|p| p.parse::<i32>().ok());
    let m = parts.next().and_then(|p| p.parse::<u32>().ok());
    match (y, m) {
        (Some(y), Some(m)) if (1..=12).contains(&m) && (2000..=2100).contains(&y) => Ok((y, m)),
        _ => Err(format!("\"{s}\" isn't a month. Use YYYY-MM, like 2026-11.")),
    }
}

/// Finds the `rel="next"` URL in a Canvas `Link` header.
fn next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let mut bits = part.split(';');
        let target = bits.next()?.trim();
        let is_next = bits.any(|p| {
            let p = p.trim().replace(' ', "");
            p == "rel=\"next\"" || p == "rel=next"
        });
        if !is_next {
            return None;
        }
        Some(target.trim_start_matches('<').trim_end_matches('>').to_string())
    })
}

/// Turns one Canvas planner item into an [`Assignment`], skipping anything that
/// isn't schoolwork with a due date (announcements, personal notes, calendar events…).
fn parse_item(item: &Value, base: &Url) -> Option<Assignment> {
    let kind = match item["plannable_type"].as_str()? {
        "assignment" => "assignment",
        "quiz" => "quiz",
        "discussion_topic" => "discussion",
        _ => return None,
    };
    let plannable = &item["plannable"];
    let title = plannable["title"].as_str().or(plannable["name"].as_str())?.to_string();

    // Prefer the real due date; `plannable_date` is Canvas' sort date for the item.
    let due_at = plannable["due_at"]
        .as_str()
        .or(item["plannable_date"].as_str())
        .filter(|s| !s.is_empty())?
        .to_string();

    // Canvas sends `submissions: false` for items that can't be submitted.
    let subs = &item["submissions"];
    let flag = |k: &str| subs.get(k).and_then(Value::as_bool).unwrap_or(false);
    let marked_done = item["planner_override"]["marked_complete"].as_bool().unwrap_or(false);
    let status = if flag("excused") {
        "excused"
    } else if flag("graded") {
        "graded"
    } else if flag("submitted") || marked_done {
        "submitted"
    } else if flag("missing") {
        "missing"
    } else if flag("late") {
        "late"
    } else {
        "not submitted"
    };

    let points = plannable["points_possible"].as_f64().or(item["plannable"]["points"].as_f64());
    let url = item["html_url"]
        .as_str()
        .and_then(|p| base.join(p).ok())
        .filter(|u| u.origin() == base.origin())
        .map(|u| u.to_string());

    Some(Assignment {
        course: item["context_name"].as_str().unwrap_or("(no course)").to_string(),
        title,
        kind,
        due_at,
        points,
        status,
        url,
    })
}

/// Compact plain-text rendering for the language model (small models do better
/// with short lines than with raw JSON).
pub fn format_for_model(items: &[Assignment], year: i32, month: u32) -> String {
    let now = Utc::now();
    let label = NaiveDate::from_ymd_opt(year, month, 1)
        .map(|d| d.format("%B %Y").to_string())
        .unwrap_or_else(|| format!("{year}-{month:02}"));
    if items.is_empty() {
        return format!("No Canvas assignments, quizzes or graded discussions are due in {label}.");
    }
    let mut s = format!(
        "Canvas items due in {label} ({} total, soonest first). Times are local.\n",
        items.len()
    );
    for a in items {
        let due = DateTime::parse_from_rfc3339(&a.due_at).ok();
        let when = due
            .map(|d| d.with_timezone(&Local).format("%a %b %-d, %-I:%M%P").to_string())
            .unwrap_or_else(|| a.due_at.clone());
        let overdue = due.is_some_and(|d| d.with_timezone(&Utc) < now)
            && matches!(a.status, "not submitted" | "missing" | "late");
        let state = if overdue { "OVERDUE, not submitted".to_string() } else { a.status.to_string() };
        let pts = a.points.map(|p| format!(" | {p} pts")).unwrap_or_default();
        let kind = if a.kind == "assignment" { String::new() } else { format!(" [{}]", a.kind) };
        s.push_str(&format!("- {when} | {} | {}{kind}{pts} | {state}\n", a.course, a.title));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base() -> Url {
        Url::parse("https://school.instructure.com").unwrap()
    }

    #[test]
    fn normalizes_canvas_addresses() {
        assert_eq!(normalize_base_url("school.instructure.com/").unwrap(), "https://school.instructure.com");
        assert_eq!(
            normalize_base_url("https://School.Instructure.com/courses/12").unwrap(),
            "https://school.instructure.com"
        );
        assert!(normalize_base_url("http://school.instructure.com").is_err());
        assert!(normalize_base_url("https://localhost:3000").is_err());
        assert!(normalize_base_url("https://127.0.0.1").is_err());
        assert!(normalize_base_url("https://169.254.169.254").is_err());
        assert!(normalize_base_url("https://intranet").is_err());
        assert!(normalize_base_url("https://user:pw@school.instructure.com").is_err());
        assert!(normalize_base_url("   ").is_err());
    }

    #[test]
    fn finds_next_link() {
        let h = r#"<https://s.instructure.com/api/v1/planner/items?page=1>; rel="current",<https://s.instructure.com/api/v1/planner/items?page=2>; rel="next",<https://s.instructure.com/api/v1/planner/items?page=1>; rel="first""#;
        assert_eq!(next_link(h).unwrap(), "https://s.instructure.com/api/v1/planner/items?page=2");
        assert!(next_link(r#"<https://s/x?page=1>; rel="last""#).is_none());
    }

    #[test]
    fn parses_months() {
        assert_eq!(parse_month(Some("2026-12")).unwrap(), (2026, 12));
        assert_eq!(parse_month(Some("2026-12-05")).unwrap(), (2026, 12));
        assert!(parse_month(Some("2026-13")).is_err());
        assert!(parse_month(Some("soon")).is_err());
        assert!(parse_month(None).is_ok());
        let (s, e) = month_bounds(2026, 12).unwrap();
        assert!(e > s);
        assert!((e - s).num_hours() >= 31 * 24 - 1);
    }

    #[test]
    fn parses_planner_items() {
        let item = json!({
            "plannable_type": "assignment",
            "context_name": "CS 101",
            "plannable_date": "2026-12-03T05:59:00Z",
            "html_url": "/courses/1/assignments/9",
            "submissions": { "submitted": true, "graded": false, "missing": false, "late": false, "excused": false },
            "plannable": { "title": "Homework 5", "due_at": "2026-12-03T05:59:00Z", "points_possible": 20.0 }
        });
        let a = parse_item(&item, &base()).unwrap();
        assert_eq!(a.title, "Homework 5");
        assert_eq!(a.course, "CS 101");
        assert_eq!(a.status, "submitted");
        assert_eq!(a.points, Some(20.0));
        assert_eq!(a.url.as_deref(), Some("https://school.instructure.com/courses/1/assignments/9"));

        // `submissions: false` is what Canvas sends for non-submittable items.
        let quiz = json!({
            "plannable_type": "quiz", "context_name": "Bio", "plannable_date": "2026-12-04T10:00:00Z",
            "submissions": false, "plannable": { "title": "Quiz 2" }
        });
        let q = parse_item(&quiz, &base()).unwrap();
        assert_eq!((q.kind, q.status), ("quiz", "not submitted"));

        // Links off the Canvas origin are dropped.
        let evil = json!({
            "plannable_type": "assignment", "plannable_date": "2026-12-04T10:00:00Z",
            "html_url": "https://evil.example/x", "plannable": { "title": "X" }
        });
        assert!(parse_item(&evil, &base()).unwrap().url.is_none());

        // Not schoolwork → skipped.
        assert!(parse_item(&json!({"plannable_type": "announcement", "plannable": {"title": "Hi"}}), &base()).is_none());
        assert!(parse_item(&json!({"plannable_type": "planner_note", "plannable": {"title": "Hi"}}), &base()).is_none());
    }

    #[test]
    fn formats_for_the_model() {
        assert!(format_for_model(&[], 2026, 12).contains("No Canvas"));
        let a = Assignment {
            course: "CS 101".into(),
            title: "Homework 5".into(),
            kind: "assignment",
            due_at: "2099-12-03T05:59:00Z".into(),
            points: Some(20.0),
            status: "not submitted",
            url: None,
        };
        let s = format_for_model(&[a], 2099, 12);
        assert!(s.contains("December 2099"));
        assert!(s.contains("CS 101 | Homework 5 | 20 pts | not submitted"));
    }
}
