//! Plain-English activity labels ("Reading src/app.js", "Running tests") for the person watching.

use std::path::Path;

/// What to show for one engine tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub label: String,
    pub detail: Option<String>,
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() > max { s.chars().take(max.saturating_sub(1)).collect::<String>() + "…" } else { s.to_string() }
}

/// A project-relative display form of a path the engine reported.
pub fn display_rel(root: &Path, path: &str) -> String {
    let p = Path::new(path);
    let rel = p.strip_prefix(root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string());
    let rel = if rel.is_empty() { ".".to_string() } else { rel };
    clip(&rel, 80)
}

fn files(root: &Path, paths: &[String]) -> Option<String> {
    let first = paths.first()?;
    let shown = display_rel(root, first);
    Some(match paths.len() {
        1 => shown,
        n => format!("{shown} and {} more", n - 1),
    })
}

/// Is this tool one that changes files?
pub fn is_edit_tool(tool: &str) -> bool {
    matches!(
        tool.to_ascii_lowercase().as_str(),
        "edit" | "write" | "patch" | "multiedit" | "apply_patch" | "create" | "delete" | "remove" | "move" | "rename" | "str_replace"
    )
}

/// The label for a command line, by what it does.
pub fn describe_command(command: &str) -> String {
    let c = command.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| c.contains(n));
    if has(&[
        "cargo test", "npm test", "npm run test", "yarn test", "pnpm test", "pytest", "go test", "jest", "vitest", "mvn test",
        "gradle test", "make test", "rspec", "swift test", "dotnet test", "unittest", "phpunit", "mix test",
    ]) {
        "Running tests".to_string()
    } else if has(&["git commit"]) {
        "Committing changes".to_string()
    } else if has(&["git push"]) {
        "Pushing code".to_string()
    } else if has(&["git checkout", "git switch"]) {
        "Switching branches".to_string()
    } else if has(&["git add"]) {
        "Staging changes".to_string()
    } else if has(&["git status", "git diff", "git log", "git show", "git blame", "git branch"]) {
        "Looking at the git history".to_string()
    } else if has(&["npm install", "npm ci", "yarn add", "yarn install", "pnpm install", "pnpm add", "pip install", "cargo add", "bundle install", "poetry install"]) {
        "Installing packages".to_string()
    } else if has(&["cargo build", "cargo check", "npm run build", "yarn build", "pnpm build", "tsc", "go build", "mvn package", "gradle build", "swift build", "vite build", "webpack", "make build"]) {
        "Building the project".to_string()
    } else if has(&["eslint", "prettier", "ruff", "clippy", "cargo fmt", "gofmt", "black ", "rustfmt"]) {
        "Checking code style".to_string()
    } else {
        let first = c.split_whitespace().next().unwrap_or("");
        if matches!(first, "ls" | "find" | "tree" | "cat" | "head" | "tail" | "grep" | "rg" | "wc" | "pwd" | "echo" | "stat" | "file") {
            "Looking around the project".to_string()
        } else {
            "Running a command".to_string()
        }
    }
}

/// The activity label for a tool call.
pub fn describe_tool(root: &Path, tool: &str, title: &str, paths: &[String], command: Option<&str>) -> Label {
    if let Some(cmd) = command {
        return Label { label: describe_command(cmd), detail: Some(clip(cmd.trim(), 300)) };
    }
    let name = tool.to_ascii_lowercase();
    let target = files(root, paths);
    let detail = target.clone();
    let label = match name.as_str() {
        "read" | "view" | "cat" | "open" => match &target {
            Some(t) => format!("Reading {t}"),
            None => "Reading a file".to_string(),
        },
        n if is_edit_tool(n) => match &target {
            Some(t) => format!("Editing {t}"),
            None => "Editing files".to_string(),
        },
        "grep" | "glob" | "list" | "ls" | "find" | "search" | "codesearch" => "Searching the project".to_string(),
        "webfetch" | "websearch" | "fetch" => "Looking something up online".to_string(),
        "task" | "agent" | "subagent" => "Working on a sub-task".to_string(),
        "question" => "Asking you a question".to_string(),
        "execute" => "Using Code Mode".to_string(),
        "skill" => "Loading a skill".to_string(),
        "generate_image" => "Generating an image".to_string(),
        "todowrite" | "todoread" | "todo" | "plan" => "Planning the work".to_string(),
        _ => {
            let t = title.trim();
            if t.is_empty() { "Working".to_string() } else { clip(t, 120) }
        }
    };
    Label { label, detail }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_plain_english() {
        let root = Path::new("/p");
        assert_eq!(describe_tool(root, "read", "", &["/p/src/app.js".into()], None).label, "Reading src/app.js");
        assert_eq!(describe_tool(root, "edit", "", &["src/a.rs".into(), "src/b.rs".into()], None).label, "Editing src/a.rs and 1 more");
        assert_eq!(describe_tool(root, "bash", "", &[], Some("cargo test --all")).label, "Running tests");
        assert_eq!(describe_tool(root, "bash", "", &[], Some("npm install left-pad")).label, "Installing packages");
        assert_eq!(describe_tool(root, "bash", "", &[], Some("git commit -m x")).label, "Committing changes");
        assert_eq!(describe_tool(root, "bash", "", &[], Some("ls -la")).label, "Looking around the project");
        assert_eq!(describe_tool(root, "bash", "", &[], Some("./deploy.sh")).label, "Running a command");
        assert_eq!(describe_tool(root, "grep", "", &[], None).label, "Searching the project");
        assert_eq!(describe_tool(root, "mystery", "Doing a thing", &[], None).label, "Doing a thing");
        assert_eq!(describe_tool(root, "mystery", "", &[], None).label, "Working");
    }
}
