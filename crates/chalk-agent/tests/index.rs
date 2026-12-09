//! The local file index.

mod common;

use chalk_agent::index::{FileIndex, IndexOptions, is_summary_relevant};
use common::*;

fn s(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

#[tokio::test]
async fn git_index_honours_gitignore_and_hashes_only_small_text_files() {
    let r = init_repo();
    write(&r.path, "target/debug/app", "ignored by .gitignore\n");
    write(&r.path, "node_modules/dep/index.js", "ignored too\n");
    write(&r.path, "untracked.txt", "not committed yet\n");
    write(&r.path, "build.log", "x");
    write(&r.path, ".gitignore", "target/\nnode_modules/\n*.log\n");
    std::fs::write(r.path.join("logo.png"), [0u8, 1, 2, 3]).unwrap();
    write(&r.path, "huge.txt", &"x".repeat(5000));
    let opts = IndexOptions { hash_cap: 1000, ..IndexOptions::default() };
    let idx = FileIndex::build(&r.path, "prj_i", opts).await.unwrap();
    assert!(idx.git);
    let paths = idx.paths();
    assert!(paths.contains(&"src/main.rs".to_string()) && paths.contains(&"untracked.txt".to_string()));
    assert!(paths.iter().all(|p| !p.starts_with("target/") && !p.starts_with("node_modules/") && p != "build.log" && !p.starts_with(".git/")), "{paths:?}");
    let main = idx.get("src/main.rs").unwrap();
    assert_eq!(main.sha256.as_deref(), Some(chalk_agent::util::sha256_hex(b"fn main() {\n    println!(\"hello\");\n}\n").as_str()));
    assert_eq!(main.size, 37);
    assert!(main.mtime_ms > 0);
    assert!(idx.get("logo.png").unwrap().sha256.is_none(), "binary files are indexed without a hash");
    assert!(idx.get("huge.txt").unwrap().sha256.is_none(), "over the cap: no hash");
    assert_eq!(idx.get("huge.txt").unwrap().size, 5000);
}

#[tokio::test]
async fn incremental_updates_track_adds_edits_deletes_and_ignored_files() {
    let r = init_repo();
    let mut idx = FileIndex::build(&r.path, "prj_i", IndexOptions::default()).await.unwrap();
    let initial = idx.len();
    let old_hash = idx.get("src/lib.rs").unwrap().sha256.clone();

    write(&r.path, "src/lib.rs", "pub fn changed() {}\n");
    write(&r.path, "src/added.rs", "pub fn added() {}\n");
    std::fs::remove_file(r.path.join("README.md")).unwrap();
    write(&r.path, "target/out.bin", "ignored by git\n");
    write(&r.path, "newdir/a.txt", "a\n");
    write(&r.path, "newdir/b.txt", "b\n");
    let u = idx.reindex_incremental(&s(&["src/lib.rs", "src/added.rs", "README.md", "target/out.bin", "newdir"])).await;
    assert_eq!(u.added, s(&["newdir/a.txt", "newdir/b.txt", "src/added.rs"]));
    assert_eq!(u.modified, s(&["src/lib.rs"]));
    assert_eq!(u.removed, s(&["README.md"]));
    assert!(u.summary_relevant.contains(&"README.md".to_string()), "{:?}", u.summary_relevant);
    assert_ne!(idx.get("src/lib.rs").unwrap().sha256, old_hash);
    assert!(idx.get("target/out.bin").is_none(), "git ignores it, so the index does");
    assert_eq!(idx.len(), initial + 3 - 1);

    // Unchanged paths produce an empty update.
    assert!(idx.reindex_incremental(&s(&["src/lib.rs"])).await.is_empty());
    // A directory removed wholesale takes its files with it.
    std::fs::remove_dir_all(r.path.join("newdir")).unwrap();
    let u = idx.reindex_incremental(&s(&["newdir"])).await;
    assert_eq!(u.removed, s(&["newdir/a.txt", "newdir/b.txt"]));
    // A tracked file that becomes ignored disappears from the index.
    write(&r.path, ".gitignore", "target/\nnode_modules/\nsrc/added.rs\n");
    let u = idx.reindex_incremental(&s(&["src/added.rs", ".gitignore"])).await;
    assert!(u.removed.contains(&"src/added.rs".to_string()), "{u:?}");
    assert!(idx.get("src/added.rs").is_none());
    // Hostile paths are ignored.
    assert!(idx.reindex_incremental(&s(&["../../etc/passwd", "/etc/hosts", ".git/HEAD"])).await.is_empty());
}

#[tokio::test]
async fn manifest_and_entry_point_changes_invalidate_the_summary() {
    let r = init_repo();
    let mut idx = FileIndex::build(&r.path, "prj_i", IndexOptions::default()).await.unwrap();
    write(&r.path, "src/helper.rs", "pub fn h() {}\n");
    let u = idx.reindex_incremental(&s(&["src/helper.rs"])).await;
    assert!(!u.invalidates_summary());
    write(&r.path, "Cargo.toml", "[package]\nname = \"renamed\"\n");
    let u = idx.reindex_incremental(&s(&["Cargo.toml"])).await;
    assert!(u.invalidates_summary());
    assert_eq!(u.summary_relevant, s(&["Cargo.toml"]));
    write(&r.path, "src/main.rs", "fn main() { /* new entry */ }\n");
    assert!(idx.reindex_incremental(&s(&["src/main.rs"])).await.invalidates_summary());
    assert!(is_summary_relevant("package.json") && !is_summary_relevant("src/deep/er/x.rs"));
}

#[tokio::test]
async fn plain_folder_index_uses_builtin_ignores_and_persists() {
    let t = tmp();
    let folder = t.join("site");
    write(&folder, "index.html", "<h1>x</h1>");
    write(&folder, "css/site.css", "body{}");
    write(&folder, "node_modules/lib/x.js", "x");
    write(&folder, "dist/bundle.js", "x");
    write(&folder, ".DS_Store", "x");
    let mut idx = FileIndex::build(&folder, "prj_f", IndexOptions::default()).await.unwrap();
    assert!(!idx.git);
    assert_eq!(idx.paths(), s(&["css/site.css", "index.html"]));
    write(&folder, "about.html", "<p>about</p>");
    write(&folder, "dist/other.js", "x");
    let u = idx.reindex_incremental(&s(&["about.html", "dist/other.js"])).await;
    assert_eq!(u.added, s(&["about.html"]));

    let d = dev(&t);
    idx.save(&d).unwrap();
    let loaded = FileIndex::load(&d, "prj_f", &folder, IndexOptions::default()).unwrap().unwrap();
    assert_eq!(loaded.paths(), idx.paths());
    assert_eq!(loaded.get("index.html"), idx.get("index.html"));
    // An index saved for another root is not reused.
    assert!(FileIndex::load(&d, "prj_f", &t.join("elsewhere"), IndexOptions::default()).unwrap().is_none());
    assert!(FileIndex::load(&d, "prj_missing", &folder, IndexOptions::default()).unwrap().is_none());
}

#[tokio::test]
async fn max_files_caps_the_walk() {
    let t = tmp();
    for i in 0..30 {
        write(&t.path, &format!("f{i:02}.txt"), "x");
    }
    let idx = FileIndex::build(&t.path, "prj_cap", IndexOptions { max_files: 10, ..IndexOptions::default() }).await.unwrap();
    assert_eq!(idx.len(), 10);
    assert!(idx.truncated);
}
