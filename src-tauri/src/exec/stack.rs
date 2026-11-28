//! Project detection, two layers:
//!  * `Layout` / `detect_layout`: the small, cheap, shallow view (root, `src-tauri`, one level down) that the
//!    allow-list (`policy.rs`) and the default verification steps (`verify/config.rs`) call on every tool
//!    use. Its API is unchanged since Slice 3.
//!  * `StackInfo` / `detect_stack`: the full picture (Slice 4): Rust, Node/TypeScript, Python and Go projects
//!    at any depth up to `MAX_DEPTH`, monorepo workspaces, package managers and framework tags. It is stored
//!    in `workspaces.stack_json` by the indexer and refreshed whenever a manifest changes.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeInfo {
    pub scripts: Vec<String>,
    pub pnpm_lock: bool,
    pub node_modules: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    /// Folder (relative to the root, `.` for the root itself) holding the Cargo manifest.
    pub rust_dir: Option<String>,
    pub node: Option<NodeInfo>,
}

impl Layout {
    pub fn stacks(&self) -> Vec<String> {
        let mut v = vec![];
        if self.rust_dir.is_some() {
            v.push("rust".to_string());
        }
        if self.node.is_some() {
            v.push("node".to_string());
        }
        v
    }
}

pub fn detect_layout(root: &Path) -> Layout {
    let mut l = Layout::default();
    if root.join("Cargo.toml").is_file() {
        l.rust_dir = Some(".".into());
    } else if root.join("src-tauri/Cargo.toml").is_file() {
        l.rust_dir = Some("src-tauri".into());
    } else if let Ok(rd) = std::fs::read_dir(root) {
        let mut subs: Vec<String> = rd
            .flatten()
            .filter(|e| e.path().join("Cargo.toml").is_file())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.') && n != "target" && n != "node_modules")
            .collect();
        subs.sort();
        l.rust_dir = subs.into_iter().next();
    }
    if let Ok(text) = std::fs::read_to_string(root.join("package.json")) {
        let scripts = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("scripts").and_then(|s| s.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>())))
            .unwrap_or_default();
        l.node = Some(NodeInfo { scripts, pnpm_lock: root.join("pnpm-lock.yaml").is_file(), node_modules: root.join("node_modules").is_dir() });
    }
    l
}

// ------------------------------------------------------------------ full stack detection (Slice 4)

pub const MAX_DEPTH: usize = 4;
const MAX_DIRS: usize = 4000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    /// Folder relative to the workspace root, `.` for the root itself.
    pub dir: String,
    /// `rust` | `node` | `python` | `go`.
    pub kind: String,
    pub name: Option<String>,
    /// cargo | pnpm | npm | yarn | bun | poetry | uv | pipenv | pip | go
    pub manager: Option<String>,
    pub scripts: Vec<String>,
    pub typescript: bool,
    /// Declared workspace members (Cargo `[workspace] members`, package.json `workspaces`, go.work `use`).
    pub members: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StackInfo {
    /// Language families, e.g. `["rust", "node", "typescript"]`.
    pub stacks: Vec<String>,
    /// Frameworks and tools, e.g. `["tauri", "react", "vite", "tailwind"]`.
    pub tags: Vec<String>,
    pub projects: Vec<Project>,
    pub monorepo: bool,
}

impl StackInfo {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }
    /// Accepts both the Slice 4 object and the Slice 1 `["rust","ts"]` array stored in older databases.
    pub fn from_json(s: &str) -> StackInfo {
        match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(a)) => StackInfo { stacks: a.into_iter().filter_map(|v| v.as_str().map(String::from)).collect(), ..Default::default() },
            Ok(v @ Value::Object(_)) => serde_json::from_value(v).unwrap_or_default(),
            _ => StackInfo::default(),
        }
    }
}

/// File names whose change can alter the detected stack (the watcher refreshes `stack_json` on these).
pub fn is_manifest_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "cargo.toml" | "package.json" | "pnpm-workspace.yaml" | "pnpm-lock.yaml" | "package-lock.json" | "yarn.lock" | "bun.lockb" | "bun.lock"
            | "pyproject.toml" | "setup.py" | "pipfile" | "poetry.lock" | "uv.lock" | "go.mod" | "go.work" | "tauri.conf.json"
    ) || (n.starts_with("tsconfig") && n.ends_with(".json"))
        || (n.starts_with("requirements") && n.ends_with(".txt"))
}

fn read(p: &Path) -> Option<String> {
    let bytes = std::fs::read(p).ok()?;
    if bytes.len() > 512 * 1024 {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).trim_start_matches('\u{feff}').to_string())
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent == "." { name.to_string() } else { format!("{parent}/{name}") }
}

fn rust_project(dir_abs: &Path, dir: &str, text: &str) -> Project {
    let mut p = Project { dir: dir.into(), kind: "rust".into(), manager: Some("cargo".into()), ..Default::default() };
    if let Ok(v) = text.parse::<toml::Table>() {
        p.name = v.get("package").and_then(|x| x.get("name")).and_then(|x| x.as_str()).map(String::from);
        if let Some(ws) = v.get("workspace").and_then(|x| x.get("members")).and_then(|x| x.as_array()) {
            p.members = ws.iter().filter_map(|m| m.as_str().map(String::from)).collect();
        }
        let has_dep = |name: &str| {
            ["dependencies", "build-dependencies"].iter().any(|t| v.get(*t).and_then(|d| d.get(name)).is_some())
        };
        if has_dep("tauri") || has_dep("tauri-build") || dir_abs.join("tauri.conf.json").is_file() || dir.ends_with("src-tauri") {
            p.tags.push("tauri".into());
        }
        for (dep, tag) in [("tokio", "tokio"), ("axum", "axum"), ("actix-web", "actix"), ("bevy", "bevy"), ("rusqlite", "sqlite")] {
            if has_dep(dep) {
                p.tags.push(tag.into());
            }
        }
    }
    p
}

fn node_project(dir_abs: &Path, dir: &str, text: &str) -> Project {
    let mut p = Project { dir: dir.into(), kind: "node".into(), ..Default::default() };
    let json: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    p.name = json.get("name").and_then(|v| v.as_str()).map(String::from);
    p.scripts = json.get("scripts").and_then(|v| v.as_object()).map(|o| o.keys().cloned().collect()).unwrap_or_default();
    match json.get("workspaces") {
        Some(Value::Array(a)) => p.members = a.iter().filter_map(|m| m.as_str().map(String::from)).collect(),
        Some(Value::Object(o)) => {
            if let Some(a) = o.get("packages").and_then(|v| v.as_array()) {
                p.members = a.iter().filter_map(|m| m.as_str().map(String::from)).collect();
            }
        }
        _ => {}
    }
    if dir_abs.join("pnpm-workspace.yaml").is_file() && p.members.is_empty() {
        p.members.push("(pnpm-workspace.yaml)".into());
    }
    // Package manager: the `packageManager` field wins, then lockfiles.
    let pm_field = json.get("packageManager").and_then(|v| v.as_str()).map(|s| s.split('@').next().unwrap_or("").to_string());
    p.manager = pm_field.filter(|s| !s.is_empty()).or_else(|| {
        [("pnpm-lock.yaml", "pnpm"), ("yarn.lock", "yarn"), ("bun.lockb", "bun"), ("bun.lock", "bun"), ("package-lock.json", "npm")]
            .iter()
            .find(|(f, _)| dir_abs.join(f).is_file())
            .map(|(_, m)| m.to_string())
    });
    p.typescript = dir_abs.join("tsconfig.json").is_file()
        || std::fs::read_dir(dir_abs).map(|rd| rd.flatten().any(|e| { let n = e.file_name().to_string_lossy().to_ascii_lowercase(); n.starts_with("tsconfig") && n.ends_with(".json") })).unwrap_or(false);
    let mut deps = BTreeSet::new();
    for k in ["dependencies", "devDependencies", "peerDependencies"] {
        if let Some(o) = json.get(k).and_then(|v| v.as_object()) {
            deps.extend(o.keys().cloned());
        }
    }
    let has = |n: &str| deps.contains(n);
    for (cond, tag) in [
        (has("react"), "react"),
        (has("vue"), "vue"),
        (has("svelte"), "svelte"),
        (has("next"), "next"),
        (has("vite"), "vite"),
        (has("tailwindcss") || has("@tailwindcss/vite"), "tailwind"),
        (has("@tauri-apps/api") || has("@tauri-apps/cli"), "tauri"),
        (has("express"), "express"),
        (has("electron"), "electron"),
        (has("typescript"), "typescript"),
    ] {
        if cond {
            p.tags.push(tag.into());
        }
    }
    p
}

fn python_project(dir_abs: &Path, dir: &str) -> Project {
    let mut p = Project { dir: dir.into(), kind: "python".into(), ..Default::default() };
    let py = read(&dir_abs.join("pyproject.toml")).and_then(|t| t.parse::<toml::Table>().ok());
    if let Some(v) = &py {
        p.name = v.get("project").and_then(|x| x.get("name")).or_else(|| v.get("tool").and_then(|t| t.get("poetry")).and_then(|x| x.get("name"))).and_then(|x| x.as_str()).map(String::from);
    }
    let has_tool = |n: &str| py.as_ref().and_then(|v| v.get("tool")).and_then(|t| t.get(n)).is_some();
    p.manager = Some(
        if dir_abs.join("uv.lock").is_file() || has_tool("uv") { "uv" }
        else if dir_abs.join("poetry.lock").is_file() || has_tool("poetry") { "poetry" }
        else if dir_abs.join("Pipfile").is_file() { "pipenv" }
        else { "pip" }
        .into(),
    );
    if has_tool("pytest") || dir_abs.join("pytest.ini").is_file() {
        p.tags.push("pytest".into());
    }
    p
}

fn go_project(dir: &str, text: &str) -> Project {
    let name = text.lines().find_map(|l| l.trim().strip_prefix("module ").map(|m| m.trim().trim_matches('"').to_string()));
    Project { dir: dir.into(), kind: "go".into(), name, manager: Some("go".into()), ..Default::default() }
}

/// Detects every project below `root`, up to `MAX_DEPTH` folders deep. `prune(rel_dir)` returns true for folders
/// that must not be entered (built-in skips, `.gitignore` matches, user excludes), so `node_modules` or a
/// vendored checkout never produces phantom projects. Pure filesystem reads; never follows symlinks.
pub fn detect_stack(root: &Path, prune: &dyn Fn(&str) -> bool) -> StackInfo {
    let mut projects: Vec<Project> = vec![];
    let mut queue: Vec<(String, usize)> = vec![(".".into(), 0)];
    let mut visited = 0usize;
    let mut go_work = false;
    while let Some((rel, depth)) = queue.pop() {
        visited += 1;
        if visited > MAX_DIRS {
            break;
        }
        let abs = if rel == "." { root.to_path_buf() } else { root.join(&rel) };
        let Ok(rd) = std::fs::read_dir(&abs) else { continue };
        let mut subdirs = vec![];
        let mut names = BTreeSet::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth < MAX_DEPTH && !crate::scope::is_git_component(&name) && !prune(&join_rel(&rel, &name)) {
                    subdirs.push(name);
                }
            } else if ft.is_file() {
                names.insert(name);
            }
        }
        if names.contains("Cargo.toml") {
            if let Some(t) = read(&abs.join("Cargo.toml")) {
                projects.push(rust_project(&abs, &rel, &t));
            }
        }
        if names.contains("package.json") {
            if let Some(t) = read(&abs.join("package.json")) {
                projects.push(node_project(&abs, &rel, &t));
            }
        }
        if names.contains("pyproject.toml") || names.contains("setup.py") || names.contains("Pipfile") || names.iter().any(|n| n.starts_with("requirements") && n.ends_with(".txt")) {
            projects.push(python_project(&abs, &rel));
        }
        if names.contains("go.mod") {
            if let Some(t) = read(&abs.join("go.mod")) {
                projects.push(go_project(&rel, &t));
            }
        }
        if names.contains("go.work") {
            go_work = true;
        }
        subdirs.sort();
        for d in subdirs.into_iter().rev() {
            queue.push((join_rel(&rel, &d), depth + 1));
        }
    }
    projects.sort_by(|a, b| (a.dir != ".", &a.dir, &a.kind).cmp(&(b.dir != ".", &b.dir, &b.kind)));
    let mut stacks: Vec<String> = vec![];
    for k in ["rust", "node", "python", "go"] {
        if projects.iter().any(|p| p.kind == k) {
            stacks.push(k.into());
        }
    }
    if projects.iter().any(|p| p.kind == "node" && (p.typescript || p.tags.iter().any(|t| t == "typescript"))) {
        stacks.insert(stacks.iter().position(|s| s == "node").map(|i| i + 1).unwrap_or(stacks.len()), "typescript".into());
    }
    let tags: BTreeSet<String> = projects.iter().flat_map(|p| p.tags.iter().cloned()).filter(|t| t != "typescript").collect();
    let workspace_declared = projects.iter().any(|p| !p.members.is_empty()) || go_work;
    let same_kind_twice = ["rust", "node", "python", "go"].iter().any(|k| projects.iter().filter(|p| p.kind == *k).count() > 1);
    StackInfo { stacks, tags: tags.into_iter().collect(), projects, monorepo: workspace_declared || same_kind_twice }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-stack-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn detects_conduit_style_tauri_layout() {
        let d = dir();
        std::fs::create_dir_all(d.join("src-tauri")).unwrap();
        std::fs::write(d.join("src-tauri/Cargo.toml"), "[package]").unwrap();
        std::fs::write(d.join("package.json"), r#"{"scripts":{"typecheck":"tsc --noEmit","build":"vite build"}}"#).unwrap();
        std::fs::write(d.join("pnpm-lock.yaml"), "").unwrap();
        let l = detect_layout(&d);
        assert_eq!(l.rust_dir.as_deref(), Some("src-tauri"));
        let n = l.node.clone().unwrap();
        assert!(n.scripts.contains(&"typecheck".to_string()) && n.pnpm_lock && !n.node_modules);
        assert_eq!(l.stacks(), ["rust", "node"]);
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn root_manifest_wins_and_empty_dirs_have_no_stack() {
        let d = dir();
        assert!(detect_layout(&d).stacks().is_empty());
        std::fs::write(d.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(detect_layout(&d).rust_dir.as_deref(), Some("."));
        std::fs::write(d.join("package.json"), "not json").unwrap();
        assert_eq!(detect_layout(&d).node.unwrap().scripts.len(), 0, "malformed package.json still means node, with no scripts");
        std::fs::remove_dir_all(d).ok();
    }
}
