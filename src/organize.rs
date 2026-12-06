//! Keeps the student's library physically and virtually tidy.
//!
//! A file should never sit in one undifferentiated pile. Every time a file arrives (or is
//! reclassified, or a class is renamed) Chalk recomputes the folder the file belongs in —
//! `Class / Type` — moves the original into that directory, and stores the folder on the
//! document so the library can show real folders. The pass is deterministic and safe to run
//! repeatedly: a file already in the right place is left alone.
//!
//! Canvas imports and notes have no local original, but they still get a virtual folder, so
//! the library looks the same whichever way the material arrived.

use std::path::{Component, Path, PathBuf};

use crate::{
    docs,
    learner::{Document, LearnerData, now},
};

/// Where unassigned uploads wait until Chalk can tell which class they belong to.
pub const INBOX: &str = "Inbox";

#[derive(Debug, Default, Clone)]
pub struct OrganizeReport {
    /// Documents whose class was inferred during this pass.
    pub assigned: usize,
    /// Originals moved into a new folder.
    pub moved: usize,
    /// Documents whose virtual folder changed.
    pub refiled: usize,
    /// Documents left exactly where they were.
    pub unchanged: usize,
    /// Files whose original could not be found or moved.
    pub missing: usize,
}

impl OrganizeReport {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.moved > 0 {
            parts.push(format!(
                "moved {} file{}",
                self.moved,
                if self.moved == 1 { "" } else { "s" }
            ));
        }
        if self.assigned > 0 {
            parts.push(format!("filed {} in a class", self.assigned));
        }
        if self.refiled > 0 {
            parts.push(format!(
                "updated {} folder{}",
                self.refiled,
                if self.refiled == 1 { "" } else { "s" }
            ));
        }
        if self.missing > 0 {
            parts.push(format!(
                "{} original{} missing",
                self.missing,
                if self.missing == 1 { "" } else { "s" }
            ));
        }
        if parts.is_empty() {
            "Everything was already filed.".into()
        } else {
            let mut s = parts.join(", ");
            if let Some(c) = s.get_mut(0..1) {
                c.make_ascii_uppercase();
            }
            s.push('.');
            s
        }
    }
}

/// Human-readable category for a document type.
pub fn category(doc_type: &str) -> &'static str {
    match doc_type.trim().to_lowercase().as_str() {
        "syllabus" => "Syllabus",
        "review_guide" | "study_guide" => "Review guides",
        "assignment" => "Assignments",
        "slides" => "Slides",
        "notes" => "Notes",
        "worksheet" => "Worksheets",
        _ => "Other",
    }
}

/// The folder a document belongs in, e.g. `Government / Review guides`.
pub fn folder_for(data: &LearnerData, doc: &Document) -> String {
    let class = doc
        .subject_id
        .as_deref()
        .and_then(|id| data.subject(id))
        .filter(|s| !s.archived)
        .map(|s| s.name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(INBOX);
    format!("{class} / {}", category(&doc.doc_type))
}

/// Lowercase, filesystem-safe path component. Keeps spaces readable but strips separators.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.trim().chars() {
        if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                out.push(l);
            }
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_matches('-');
    let clipped: String = out.chars().take(64).collect();
    if clipped.is_empty() {
        "unsorted".into()
    } else {
        clipped
    }
}

/// Splits a display folder (`Class / Type`) into safe on-disk components.
pub fn folder_components(folder: &str) -> Vec<String> {
    let mut parts: Vec<String> = folder
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(slug)
        .collect();
    if parts.is_empty() {
        parts.push(slug(INBOX));
    }
    parts
}

fn safe_username(username: &str) -> String {
    username
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect()
}

fn is_inside(path: &Path) -> bool {
    path.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        && !path.is_absolute()
}

/// Find an existing original for a document. New uploads live under `files/<user>/`;
/// older releases stored everything flat, so this also scans one level down.
fn find_existing(base: &Path, user_dir: &Path, doc_id: &str, stored_path: &str) -> Option<PathBuf> {
    if !stored_path.is_empty() {
        let rel = Path::new(stored_path);
        if is_inside(rel) {
            let p = base.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let prefix = format!("{doc_id}__");
    let mut stack = vec![user_dir.to_path_buf()];
    let mut depth = 0;
    while let Some(dir) = stack.pop() {
        if depth > 4 {
            break;
        }
        depth += 1;
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
            {
                return Some(path);
            }
        }
    }
    None
}

fn unique_target(dir: &Path, file_name: &str) -> PathBuf {
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let mut candidate = dir.join(file_name);
    let mut n = 2;
    while candidate.exists() {
        let name = if ext.is_empty() {
            format!("{stem}-{n}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        candidate = dir.join(name);
        n += 1;
        if n > 500 {
            break;
        }
    }
    candidate
}

fn move_file(src: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    match std::fs::rename(src, dest) {
        Ok(()) => {}
        Err(_) => {
            // Different filesystem (or a platform that refuses cross-device rename).
            std::fs::copy(src, dest)?;
            std::fs::remove_file(src)?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Move one document's original into its class/type folder and update its metadata.
fn organize_one(
    data: &mut LearnerData,
    base: &Path,
    user_dir: &Path,
    idx: usize,
    report: &mut OrganizeReport,
) {
    // Infer a class when the filename/text names one of the student's classes. This is what
    // makes a later upload reorganize earlier files too.
    if data.documents[idx].subject_id.is_none() {
        let id = data.documents[idx].id.clone();
        let title = data.documents[idx].title.clone();
        let mut text: String = data.documents[idx].content.chars().take(12_000).collect();
        if text.trim().is_empty() {
            text = data.documents[idx].file_name.clone();
        }
        if let Some(subject_id) = docs::infer_subject(data, &title, &text) {
            data.documents[idx].subject_id = Some(subject_id);
            data.documents[idx].updated_at = now();
            report.assigned += 1;
            let _ = id;
        }
    }

    let folder = folder_for(data, &data.documents[idx]);
    if data.documents[idx].folder != folder {
        data.documents[idx].folder = folder.clone();
        report.refiled += 1;
    }
    data.documents[idx].organized_at = Some(now());

    // Notes and links have no original to move.
    if data.documents[idx].stored_path.is_empty() && data.documents[idx].source_kind != "upload" {
        report.unchanged += 1;
        return;
    }

    let doc_id = data.documents[idx].id.clone();
    let stored = data.documents[idx].stored_path.clone();
    let Some(src) = find_existing(base, user_dir, &doc_id, &stored) else {
        report.missing += 1;
        return;
    };
    let file_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{doc_id}__file"));
    let mut dir = user_dir.to_path_buf();
    for part in folder_components(&folder) {
        dir.push(part);
    }
    let intended = dir.join(&file_name);
    if src == intended {
        data.documents[idx].stored_path = stored;
        report.unchanged += 1;
        return;
    }
    let dest = if intended.exists() {
        unique_target(&dir, &file_name)
    } else {
        intended
    };
    match move_file(&src, &dest) {
        Ok(()) => {
            if let Ok(rel) = dest.strip_prefix(base) {
                data.documents[idx].stored_path = rel.to_string_lossy().replace('\\', "/");
            }
            report.moved += 1;
        }
        Err(_) => {
            report.missing += 1;
        }
    }
}

/// Refile every document for one student. Returns a small report for the UI/agent.
pub fn organize(data: &mut LearnerData, base: &Path, username: &str) -> OrganizeReport {
    let mut report = OrganizeReport::default();
    let user_dir = base.join("files").join(safe_username(username));
    let _ = std::fs::create_dir_all(&user_dir);
    for idx in 0..data.documents.len() {
        organize_one(data, base, &user_dir, idx, &mut report);
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learner::Subject;

    fn tmp() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("chalk-organize-{}", crate::learner::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mkdoc(id: &str, subject: Option<&str>, doc_type: &str, stored: &str) -> Document {
        Document {
            id: id.into(),
            subject_id: subject.map(str::to_string),
            title: "Review".into(),
            doc_type: doc_type.into(),
            source_kind: "upload".into(),
            file_name: "review.pdf".into(),
            stored_path: stored.into(),
            processing_status: "ready".into(),
            ..Default::default()
        }
    }

    #[test]
    fn folders_follow_class_and_type() {
        let mut d = LearnerData::fresh("t");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "AP Government".into(),
            ..Default::default()
        });
        let doc = mkdoc("doc_1", Some("gov"), "review_guide", "");
        assert_eq!(folder_for(&d, &doc), "AP Government / Review guides");
        let doc = mkdoc("doc_2", None, "assignment", "");
        assert_eq!(folder_for(&d, &doc), "Inbox / Assignments");
    }

    #[test]
    fn moves_originals_into_class_folders() {
        let base = tmp();
        let user_dir = base.join("files").join("trig");
        std::fs::create_dir_all(&user_dir).unwrap();
        let original = user_dir.join("doc_1__review.pdf");
        std::fs::write(&original, b"hello").unwrap();
        let mut d = LearnerData::fresh("trig");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(mkdoc(
            "doc_1",
            Some("gov"),
            "review_guide",
            "files/trig/doc_1__review.pdf",
        ));
        let r = organize(&mut d, &base, "trig");
        assert_eq!(r.moved, 1);
        assert_eq!(d.documents[0].folder, "Government / Review guides");
        assert!(base.join(&d.documents[0].stored_path).is_file());
        assert!(!original.exists());
        // The destination is readable and inside the user's folder.
        assert!(d.documents[0].stored_path.contains("government"));
        assert!(d.documents[0].stored_path.contains("review-guides"));
    }

    #[test]
    fn infers_a_class_and_refiles_old_uploads() {
        let base = tmp();
        let user_dir = base.join("files").join("trig");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join("doc_1__notes.txt"), b"x").unwrap();
        let mut d = LearnerData::fresh("trig");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        let mut document = mkdoc("doc_1", None, "notes", "files/trig/doc_1__notes.txt");
        document.title = "Government study notes".into();
        d.documents.push(document);
        let r = organize(&mut d, &base, "trig");
        assert_eq!(r.assigned, 1);
        assert_eq!(d.documents[0].subject_id.as_deref(), Some("gov"));
        assert_eq!(d.documents[0].folder, "Government / Notes");
    }

    #[test]
    fn is_idempotent() {
        let base = tmp();
        let user_dir = base.join("files").join("trig");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join("doc_1__review.pdf"), b"x").unwrap();
        let mut d = LearnerData::fresh("trig");
        d.subjects.push(Subject {
            id: "gov".into(),
            name: "Government".into(),
            ..Default::default()
        });
        d.documents.push(mkdoc(
            "doc_1",
            Some("gov"),
            "review_guide",
            "files/trig/doc_1__review.pdf",
        ));
        let first = organize(&mut d, &base, "trig");
        assert_eq!(first.moved, 1);
        let second = organize(&mut d, &base, "trig");
        assert_eq!(second.moved, 0);
        assert_eq!(second.missing, 0);
    }

    #[test]
    fn path_components_are_safe() {
        assert_eq!(
            slug("AP Government: Unit 4 / Review"),
            "ap-government-unit-4-review"
        );
        assert_eq!(slug("../../etc/passwd"), "etc-passwd");
        assert!(!is_inside(Path::new("../etc/passwd")));
        assert!(is_inside(Path::new("files/trig/x.pdf")));
    }
}
