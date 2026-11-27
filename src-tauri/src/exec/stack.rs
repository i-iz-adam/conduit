//! Minimal project-layout detection used by the allow-list and the default verification config.
//! Slice 4 owns the full stack detector (ignore rules, indexing); this is the small, dependency-free
//! seed it can extend. It only looks at the root, `src-tauri`, and immediate sub-folders.

use serde_json::Value;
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
