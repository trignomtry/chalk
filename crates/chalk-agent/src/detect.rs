//! Detect a project's language, framework, entry points and build/test commands from the
//! manifests that are really on disk (`Cargo.toml`, `package.json`, `pyproject.toml`,
//! `requirements.txt`, `go.mod`, `Makefile`, `pom.xml`, …).
//!
//! This reads the filesystem every time it is called: results are *observations*, to be cached by
//! the registry with a freshness state, never trusted blindly. Commands found here are only
//! *candidates*; they become "verified" when the runner actually runs them (see
//! [`crate::registry::Registry::record_command_result`]).
//!
//! Only small metadata fields are read from manifests (name, description, dependency names,
//! script names). No file contents leave this module.

use std::path::Path;

/// Files whose change makes a cached architecture summary suspect.
pub const MANIFEST_FILES: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "Pipfile",
    "go.mod",
    "Makefile",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "Gemfile",
    "composer.json",
    "Package.swift",
    "mix.exs",
    "pubspec.yaml",
    "CMakeLists.txt",
    "deno.json",
    "tsconfig.json",
    "Dockerfile",
    "docker-compose.yml",
    "compose.yaml",
    "README.md",
];

/// A command that probably builds or tests the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedCommand {
    pub label: String,
    pub command: String,
}

impl DetectedCommand {
    fn new(label: &str, command: &str) -> Self {
        Self { label: label.to_string(), command: command.to_string() }
    }
}

/// What manifests say about a project.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detected {
    /// Project name from the main manifest, if it has one.
    pub name: Option<String>,
    /// The manifest's own one-line description (empty when it has none). READMEs are not read.
    pub description: String,
    pub language: Option<String>,
    pub framework: Option<String>,
    /// Existing files that start the program, project-relative.
    pub entry_points: Vec<String>,
    pub build_commands: Vec<DetectedCommand>,
    pub test_commands: Vec<DetectedCommand>,
    /// Manifest files that were found.
    pub manifests: Vec<String>,
}

const READ_CAP: u64 = 1024 * 1024;

fn read_text(root: &Path, rel: &str) -> Option<String> {
    use std::io::Read;
    let path = root.join(rel);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.take(READ_CAP).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn is_file(root: &Path, rel: &str) -> bool {
    root.join(rel).is_file()
}

fn is_dir(root: &Path, rel: &str) -> bool {
    root.join(rel).is_dir()
}

fn first_existing(root: &Path, candidates: &[&str]) -> Vec<String> {
    candidates.iter().filter(|c| is_file(root, c)).map(|c| c.to_string()).collect()
}

fn quoted_value(line: &str) -> Option<String> {
    let (_, v) = line.split_once('=')?;
    let v = v.trim();
    let q = v.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let inner = &v[1..];
    inner.split(q).next().map(str::to_string)
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() > max { s.chars().take(max).collect::<String>() + "…" } else { s.to_string() }
}

/// Inspect `root` and report what its manifests say.
pub fn detect_project(root: &Path) -> Detected {
    let mut d = Detected::default();
    for m in MANIFEST_FILES.iter().filter(|m| is_file(root, m)) {
        d.manifests.push(m.to_string());
    }
    cargo(root, &mut d);
    node(root, &mut d);
    python(root, &mut d);
    go(root, &mut d);
    jvm(root, &mut d);
    others(root, &mut d);
    makefile(root, &mut d);
    if d.language.is_none() && is_file(root, "index.html") {
        d.language = Some("HTML".into());
        d.entry_points.push("index.html".into());
    }
    d.entry_points.dedup();
    d.entry_points.truncate(12);
    d
}

fn set_language(d: &mut Detected, lang: &str) {
    if d.language.is_none() {
        d.language = Some(lang.to_string());
    }
}

fn set_framework(d: &mut Detected, fw: &str) {
    if d.framework.is_none() {
        d.framework = Some(fw.to_string());
    }
}

fn set_meta(d: &mut Detected, name: Option<String>, description: Option<String>) {
    if d.name.is_none() {
        d.name = name.filter(|n| !n.is_empty());
    }
    if d.description.is_empty()
        && let Some(desc) = description {
            d.description = truncate(&desc, 200);
        }
}

fn cargo(root: &Path, d: &mut Detected) {
    let Some(text) = read_text(root, "Cargo.toml") else { return };
    set_language(d, "Rust");
    let mut section = String::new();
    let (mut name, mut description) = (None, None);
    let mut deps: Vec<String> = Vec::new();
    let mut bin_paths: Vec<String> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            section = l.trim_matches(|c| c == '[' || c == ']').to_string();
            continue;
        }
        if section == "package" {
            if l.starts_with("name") {
                name = quoted_value(l);
            } else if l.starts_with("description") {
                description = quoted_value(l);
            }
        } else if section == "bin" && l.starts_with("path") {
            bin_paths.extend(quoted_value(l));
        } else if section.ends_with("dependencies")
            && let Some((k, _)) = l.split_once('=') {
                deps.push(k.trim().to_ascii_lowercase());
            }
    }
    set_meta(d, name, description);
    for (dep, fw) in [
        ("tauri", "Tauri"),
        ("axum", "Axum"),
        ("actix-web", "Actix Web"),
        ("rocket", "Rocket"),
        ("warp", "Warp"),
        ("bevy", "Bevy"),
        ("leptos", "Leptos"),
        ("yew", "Yew"),
        ("dioxus", "Dioxus"),
        ("iced", "Iced"),
        ("eframe", "egui"),
    ] {
        if deps.iter().any(|x| x == dep) {
            set_framework(d, fw);
        }
    }
    d.entry_points.extend(first_existing(root, &["src/main.rs", "src/lib.rs"]));
    for p in bin_paths {
        if is_file(root, &p) {
            d.entry_points.push(p);
        }
    }
    if let Ok(rd) = std::fs::read_dir(root.join("src/bin")) {
        let mut bins: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().extension().map(|x| x == "rs").unwrap_or(false))
            .map(|e| format!("src/bin/{}", e.file_name().to_string_lossy()))
            .collect();
        bins.sort();
        d.entry_points.extend(bins);
    }
    d.build_commands.push(DetectedCommand::new("Build", "cargo build"));
    d.test_commands.push(DetectedCommand::new("Test", "cargo test"));
}

fn node(root: &Path, d: &mut Detected) {
    let Some(text) = read_text(root, "package.json") else { return };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    let ts = is_file(root, "tsconfig.json")
        || json.pointer("/dependencies/typescript").is_some()
        || json.pointer("/devDependencies/typescript").is_some();
    set_language(d, if ts { "TypeScript" } else { "JavaScript" });
    set_meta(
        d,
        json.get("name").and_then(|v| v.as_str()).map(str::to_string),
        json.get("description").and_then(|v| v.as_str()).map(str::to_string),
    );
    let has_dep = |name: &str| {
        ["dependencies", "devDependencies", "peerDependencies"]
            .iter()
            .any(|k| json.get(*k).and_then(|o| o.get(name)).is_some())
    };
    for (dep, fw) in [
        ("next", "Next.js"),
        ("nuxt", "Nuxt"),
        ("@remix-run/react", "Remix"),
        ("astro", "Astro"),
        ("@sveltejs/kit", "SvelteKit"),
        ("svelte", "Svelte"),
        ("vue", "Vue"),
        ("expo", "Expo"),
        ("react-native", "React Native"),
        ("react", "React"),
        ("@angular/core", "Angular"),
        ("@nestjs/core", "NestJS"),
        ("express", "Express"),
        ("fastify", "Fastify"),
        ("hono", "Hono"),
        ("electron", "Electron"),
        ("vite", "Vite"),
    ] {
        if has_dep(dep) {
            set_framework(d, fw);
            break;
        }
    }
    let (run, test) = if is_file(root, "pnpm-lock.yaml") {
        ("pnpm run", "pnpm test")
    } else if is_file(root, "yarn.lock") {
        ("yarn", "yarn test")
    } else if is_file(root, "bun.lockb") || is_file(root, "bun.lock") {
        ("bun run", "bun run test")
    } else {
        ("npm run", "npm test")
    };
    let scripts = json.get("scripts").and_then(|s| s.as_object());
    if let Some(scripts) = scripts {
        if scripts.contains_key("build") {
            d.build_commands.push(DetectedCommand::new("Build", &format!("{run} build")));
        }
        if let Some(t) = scripts.get("test").and_then(|t| t.as_str())
            && !t.contains("no test specified") {
                d.test_commands.push(DetectedCommand::new("Test", test));
            }
        if scripts.contains_key("lint") {
            d.build_commands.push(DetectedCommand::new("Lint", &format!("{run} lint")));
        }
    }
    if let Some(main) = json.get("main").and_then(|m| m.as_str()) {
        let main = main.trim_start_matches("./");
        if !main.contains("..") && !Path::new(main).is_absolute() && is_file(root, main) {
            d.entry_points.push(main.to_string());
        }
    }
    d.entry_points.extend(first_existing(
        root,
        &[
            "src/index.ts", "src/index.tsx", "src/index.js", "src/main.ts", "src/main.tsx", "src/main.js",
            "src/App.tsx", "src/App.jsx", "app/page.tsx", "app/page.js", "pages/index.tsx", "pages/index.js",
            "index.ts", "index.js", "server.js", "app.js",
        ],
    ));
}

fn python(root: &Path, d: &mut Detected) {
    let pyproject = read_text(root, "pyproject.toml");
    let reqs = read_text(root, "requirements.txt");
    let pipfile = read_text(root, "Pipfile");
    let setup = read_text(root, "setup.py");
    if pyproject.is_none() && reqs.is_none() && pipfile.is_none() && setup.is_none() && !is_file(root, "setup.cfg") {
        return;
    }
    set_language(d, "Python");
    let mut combined = String::new();
    for t in [&pyproject, &reqs, &pipfile, &setup].into_iter().flatten() {
        combined.push_str(&t.to_ascii_lowercase());
        combined.push('\n');
    }
    if let Some(py) = &pyproject {
        let mut section = String::new();
        let (mut name, mut description) = (None, None);
        for line in py.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                section = l.trim_matches(|c| c == '[' || c == ']').to_string();
            } else if section == "project" || section == "tool.poetry" {
                if l.starts_with("name") {
                    name = quoted_value(l);
                } else if l.starts_with("description") {
                    description = quoted_value(l);
                }
            }
        }
        set_meta(d, name, description);
    }
    for (needle, fw) in [
        ("django", "Django"),
        ("fastapi", "FastAPI"),
        ("flask", "Flask"),
        ("streamlit", "Streamlit"),
        ("scrapy", "Scrapy"),
    ] {
        if combined.contains(needle) {
            set_framework(d, fw);
            break;
        }
    }
    d.entry_points.extend(first_existing(root, &["manage.py", "main.py", "app.py", "run.py", "__main__.py", "src/main.py"]));
    let has_tests = is_dir(root, "tests") || is_dir(root, "test");
    if combined.contains("pytest") || (has_tests && !combined.contains("unittest")) {
        d.test_commands.push(DetectedCommand::new("Test", "python -m pytest"));
    } else if has_tests {
        d.test_commands.push(DetectedCommand::new("Test", "python -m unittest discover"));
    }
}

fn go(root: &Path, d: &mut Detected) {
    let Some(text) = read_text(root, "go.mod") else { return };
    set_language(d, "Go");
    if let Some(module) = text.lines().find_map(|l| l.trim().strip_prefix("module ")) {
        let short = module.trim().rsplit('/').next().unwrap_or("").to_string();
        set_meta(d, Some(short), None);
    }
    for (needle, fw) in [("gin-gonic/gin", "Gin"), ("labstack/echo", "Echo"), ("gofiber/fiber", "Fiber"), ("go-chi/chi", "chi")] {
        if text.contains(needle) {
            set_framework(d, fw);
            break;
        }
    }
    d.entry_points.extend(first_existing(root, &["main.go"]));
    if let Ok(rd) = std::fs::read_dir(root.join("cmd")) {
        let mut cmds: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().join("main.go").is_file())
            .map(|e| format!("cmd/{}/main.go", e.file_name().to_string_lossy()))
            .collect();
        cmds.sort();
        d.entry_points.extend(cmds.into_iter().take(5));
    }
    d.build_commands.push(DetectedCommand::new("Build", "go build ./..."));
    d.test_commands.push(DetectedCommand::new("Test", "go test ./..."));
}

fn jvm(root: &Path, d: &mut Detected) {
    if let Some(pom) = read_text(root, "pom.xml") {
        set_language(d, "Java");
        if pom.contains("spring-boot") {
            set_framework(d, "Spring Boot");
        }
        d.build_commands.push(DetectedCommand::new("Build", "mvn package"));
        d.test_commands.push(DetectedCommand::new("Test", "mvn test"));
    }
    let gradle_kts = is_file(root, "build.gradle.kts");
    if gradle_kts || is_file(root, "build.gradle") {
        let text = read_text(root, if gradle_kts { "build.gradle.kts" } else { "build.gradle" }).unwrap_or_default();
        set_language(d, if gradle_kts || text.contains("kotlin") { "Kotlin" } else { "Java" });
        if text.contains("spring-boot") || text.contains("org.springframework.boot") {
            set_framework(d, "Spring Boot");
        }
        if text.contains("com.android") {
            set_framework(d, "Android");
        }
        let gradle = if is_file(root, "gradlew") { "./gradlew" } else { "gradle" };
        d.build_commands.push(DetectedCommand::new("Build", &format!("{gradle} build")));
        d.test_commands.push(DetectedCommand::new("Test", &format!("{gradle} test")));
    }
}

fn others(root: &Path, d: &mut Detected) {
    if let Some(gem) = read_text(root, "Gemfile") {
        set_language(d, "Ruby");
        if gem.contains("rails") {
            set_framework(d, "Rails");
        } else if gem.contains("sinatra") {
            set_framework(d, "Sinatra");
        }
        if is_dir(root, "spec") {
            d.test_commands.push(DetectedCommand::new("Test", "bundle exec rspec"));
        } else if is_dir(root, "test") {
            d.test_commands.push(DetectedCommand::new("Test", "bundle exec rake test"));
        }
    }
    if let Some(text) = read_text(root, "composer.json") {
        set_language(d, "PHP");
        if text.contains("laravel/framework") {
            set_framework(d, "Laravel");
        } else if text.contains("symfony/") {
            set_framework(d, "Symfony");
        }
        if text.contains("\"test\"") {
            d.test_commands.push(DetectedCommand::new("Test", "composer test"));
        }
    }
    if is_file(root, "Package.swift") {
        set_language(d, "Swift");
        d.build_commands.push(DetectedCommand::new("Build", "swift build"));
        d.test_commands.push(DetectedCommand::new("Test", "swift test"));
    } else if std::fs::read_dir(root)
        .map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".xcodeproj")))
        .unwrap_or(false)
    {
        set_language(d, "Swift");
        set_framework(d, "Xcode");
    }
    if let Some(text) = read_text(root, "mix.exs") {
        set_language(d, "Elixir");
        if text.contains("phoenix") {
            set_framework(d, "Phoenix");
        }
        d.build_commands.push(DetectedCommand::new("Build", "mix compile"));
        d.test_commands.push(DetectedCommand::new("Test", "mix test"));
    }
    if let Some(text) = read_text(root, "pubspec.yaml") {
        let flutter = text.contains("flutter:");
        set_language(d, "Dart");
        if flutter {
            set_framework(d, "Flutter");
        }
        d.test_commands.push(DetectedCommand::new("Test", if flutter { "flutter test" } else { "dart test" }));
    }
    if is_file(root, "CMakeLists.txt") {
        set_language(d, "C++");
    }
    if is_file(root, "deno.json") || is_file(root, "deno.jsonc") {
        set_language(d, "TypeScript");
        set_framework(d, "Deno");
    }
}

fn makefile(root: &Path, d: &mut Detected) {
    let Some(text) = read_text(root, "Makefile").or_else(|| read_text(root, "makefile")) else { return };
    set_language(d, "C");
    let targets: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with('\t') && !l.starts_with('#') && !l.starts_with('.'))
        .filter_map(|l| l.split_once(':'))
        .filter(|(t, rest)| {
            !t.contains(char::is_whitespace) && !t.contains('=') && !t.contains('$') && !rest.starts_with('=')
        })
        .map(|(t, _)| t)
        .collect();
    if targets.contains(&"build") && d.build_commands.is_empty() {
        d.build_commands.push(DetectedCommand::new("Build", "make build"));
    } else if targets.contains(&"all") && d.build_commands.is_empty() {
        d.build_commands.push(DetectedCommand::new("Build", "make"));
    }
    if targets.contains(&"test") && d.test_commands.is_empty() {
        d.test_commands.push(DetectedCommand::new("Test", "make test"));
    } else if targets.contains(&"check") && d.test_commands.is_empty() {
        d.test_commands.push(DetectedCommand::new("Test", "make check"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("chalk-agent-detect-{name}-{}", crate::util::random_hex(4)));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn rust_project() {
        let d = tmp("rust");
        std::fs::create_dir_all(d.join("src/bin")).unwrap();
        std::fs::write(
            d.join("Cargo.toml"),
            "[package]\nname = \"widget\"\ndescription = \"Makes widgets\"\n\n[dependencies]\naxum = \"0.7\"\n",
        )
        .unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main(){}").unwrap();
        std::fs::write(d.join("src/bin/tool.rs"), "fn main(){}").unwrap();
        let det = detect_project(&d);
        assert_eq!(det.language.as_deref(), Some("Rust"));
        assert_eq!(det.framework.as_deref(), Some("Axum"));
        assert_eq!(det.name.as_deref(), Some("widget"));
        assert_eq!(det.description, "Makes widgets");
        assert_eq!(det.entry_points, vec!["src/main.rs", "src/bin/tool.rs"]);
        assert_eq!(det.test_commands[0].command, "cargo test");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn node_project_uses_the_right_package_manager_and_skips_stub_tests() {
        let d = tmp("node");
        std::fs::write(
            d.join("package.json"),
            r#"{"name":"site","description":"A site","scripts":{"build":"next build","test":"echo \"Error: no test specified\" && exit 1"},"dependencies":{"next":"14","react":"18"},"devDependencies":{"typescript":"5"}}"#,
        )
        .unwrap();
        std::fs::write(d.join("pnpm-lock.yaml"), "").unwrap();
        let det = detect_project(&d);
        assert_eq!(det.language.as_deref(), Some("TypeScript"));
        assert_eq!(det.framework.as_deref(), Some("Next.js"));
        assert_eq!(det.build_commands[0].command, "pnpm run build");
        assert!(det.test_commands.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn python_go_and_make() {
        let d = tmp("py");
        std::fs::create_dir_all(d.join("tests")).unwrap();
        std::fs::write(d.join("requirements.txt"), "flask==3.0\npytest\n").unwrap();
        std::fs::write(d.join("app.py"), "").unwrap();
        std::fs::write(d.join("Makefile"), "build:\n\techo hi\ntest:\n\techo t\n").unwrap();
        let det = detect_project(&d);
        assert_eq!(det.language.as_deref(), Some("Python"));
        assert_eq!(det.framework.as_deref(), Some("Flask"));
        assert_eq!(det.test_commands[0].command, "python -m pytest");
        assert_eq!(det.build_commands[0].command, "make build");
        assert_eq!(det.entry_points, vec!["app.py"]);
        let _ = std::fs::remove_dir_all(d);

        let g = tmp("go");
        std::fs::create_dir_all(g.join("cmd/server")).unwrap();
        std::fs::write(g.join("go.mod"), "module example.com/acme/server\n\nrequire github.com/gin-gonic/gin v1\n").unwrap();
        std::fs::write(g.join("cmd/server/main.go"), "package main").unwrap();
        let det = detect_project(&g);
        assert_eq!(det.language.as_deref(), Some("Go"));
        assert_eq!(det.framework.as_deref(), Some("Gin"));
        assert_eq!(det.name.as_deref(), Some("server"));
        assert_eq!(det.entry_points, vec!["cmd/server/main.go"]);
        let _ = std::fs::remove_dir_all(g);
    }

    #[test]
    fn empty_folder_detects_nothing() {
        let d = tmp("empty");
        let det = detect_project(&d);
        assert!(det.language.is_none() && det.build_commands.is_empty() && det.manifests.is_empty());
        let _ = std::fs::remove_dir_all(d);
    }
}
