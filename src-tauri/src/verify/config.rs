//! Verification config: argv lists (never shell strings), stored per workspace as JSON.
//! Empty `steps` means "auto-detect from the project layout" (cargo check / cargo test / pnpm typecheck,
//! with `pnpm build` available on request).

use crate::exec::stack::Layout;
use crate::scope::lexical_components;
use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_RETRIES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Parser {
    Cargo,
    CargoTest,
    Tsc,
    #[default]
    Generic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyStep {
    pub id: String,
    pub name: String,
    pub argv: Vec<String>,
    /// Relative to the worktree root.
    #[serde(default = "dot")]
    pub cwd: String,
    #[serde(default)]
    pub parser: Parser,
    /// A failed step skips later steps in the same group (cargo test is pointless after cargo check fails).
    #[serde(default)]
    pub group: String,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    /// Only runs when verification is asked to include the build.
    #[serde(default)]
    pub build_only: bool,
    /// Path (relative to `cwd`) that must exist, e.g. `node_modules`.
    #[serde(default)]
    pub requires: Option<String>,
}

fn dot() -> String {
    ".".into()
}
fn default_timeout() -> u64 {
    1200
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyConfig {
    #[serde(default)]
    pub steps: Vec<VerifyStep>,
    #[serde(default = "default_retries")]
    pub max_retries: u32,
}

fn default_retries() -> u32 {
    DEFAULT_MAX_RETRIES
}

impl Default for VerifyConfig {
    fn default() -> Self {
        Self { steps: vec![], max_retries: DEFAULT_MAX_RETRIES }
    }
}

fn step(id: &str, name: &str, argv: &[&str], cwd: &str, parser: Parser, group: &str) -> VerifyStep {
    VerifyStep { id: id.into(), name: name.into(), argv: argv.iter().map(|s| s.to_string()).collect(), cwd: cwd.into(), parser, group: group.into(), timeout_secs: default_timeout(), build_only: false, requires: None }
}

pub fn default_steps(layout: &Layout) -> Vec<VerifyStep> {
    let mut v = vec![];
    if let Some(dir) = &layout.rust_dir {
        v.push(step("cargo-check", "cargo check", &["cargo", "check"], dir, Parser::Cargo, "rust"));
        v.push(step("cargo-test", "cargo test", &["cargo", "test"], dir, Parser::CargoTest, "rust"));
    }
    if let Some(node) = &layout.node {
        if node.scripts.iter().any(|s| s == "typecheck") {
            let mut s = step("pnpm-typecheck", "pnpm typecheck", &["pnpm", "typecheck"], ".", Parser::Tsc, "node");
            s.requires = Some("node_modules".into());
            v.push(s);
        }
        if node.scripts.iter().any(|s| s == "build") {
            let mut s = step("pnpm-build", "pnpm build", &["pnpm", "build"], ".", Parser::Tsc, "node");
            s.requires = Some("node_modules".into());
            s.build_only = true;
            v.push(s);
        }
    }
    v
}

const SHELLS: [&str; 9] = ["cmd", "powershell", "pwsh", "bash", "sh", "zsh", "fish", "wsl", "nu"];

/// Checks user-supplied steps. They are argv lists run without a shell, so shells themselves are rejected:
/// `["cmd","/c","a && b"]` would silently bring `&&` back.
pub fn validate_steps(steps: &[VerifyStep]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for s in steps {
        if s.id.trim().is_empty() || !s.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("step id `{}` must be letters, digits, `-` or `_`", s.id));
        }
        if !seen.insert(s.id.clone()) {
            return Err(format!("duplicate step id `{}`", s.id));
        }
        let Some(program) = s.argv.first() else { return Err(format!("step `{}` has an empty command", s.id)) };
        if program.contains(['/', '\\']) {
            return Err(format!("step `{}`: use a bare program name found on PATH, not a path", s.id));
        }
        let stem = program.to_ascii_lowercase();
        let stem = stem.trim_end_matches(".exe");
        if SHELLS.contains(&stem) {
            return Err(format!("step `{}`: shells are not allowed. Give the program and its arguments as separate items (no `&&`, pipes or redirects)", s.id));
        }
        if s.argv.iter().any(|a| a.contains(['\n', '\r', '\0'])) {
            return Err(format!("step `{}`: arguments must be single-line", s.id));
        }
        if s.cwd != "." {
            lexical_components(&s.cwd).map_err(|e| format!("step `{}`: working directory: {e}", s.id))?;
        }
        if let Some(r) = &s.requires {
            lexical_components(r).map_err(|e| format!("step `{}`: requires: {e}", s.id))?;
        }
        if s.timeout_secs == 0 || s.timeout_secs > 6 * 3600 {
            return Err(format!("step `{}`: timeout must be between 1 second and 6 hours", s.id));
        }
    }
    Ok(())
}

impl VerifyConfig {
    pub fn effective_steps(&self, layout: &Layout) -> Vec<VerifyStep> {
        if self.steps.is_empty() { default_steps(layout) } else { self.steps.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::stack::NodeInfo;

    fn conduit_layout() -> Layout {
        Layout { rust_dir: Some("src-tauri".into()), node: Some(NodeInfo { scripts: vec!["typecheck".into(), "build".into()], pnpm_lock: true, node_modules: false }) }
    }

    #[test]
    fn defaults_follow_the_layout_and_never_contain_shell_syntax() {
        let steps = default_steps(&conduit_layout());
        let ids: Vec<_> = steps.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["cargo-check", "cargo-test", "pnpm-typecheck", "pnpm-build"]);
        assert_eq!(steps[0].argv, ["cargo", "check"]);
        assert_eq!(steps[0].cwd, "src-tauri");
        assert!(steps[3].build_only && !steps[2].build_only);
        assert_eq!(steps[2].requires.as_deref(), Some("node_modules"));
        assert!(steps.iter().all(|s| s.argv.iter().all(|a| !a.contains("&&"))));
        assert!(validate_steps(&steps).is_ok());
        assert!(default_steps(&Layout::default()).is_empty());
        let no_typecheck = Layout { rust_dir: None, node: Some(NodeInfo { scripts: vec!["dev".into()], ..Default::default() }) };
        assert!(default_steps(&no_typecheck).is_empty());
    }

    #[test]
    fn validation_rejects_shells_paths_and_bad_ids() {
        let ok = step("a", "a", &["cargo", "test"], ".", Parser::Generic, "");
        assert!(validate_steps(&[ok.clone()]).is_ok());
        for (argv, why) in [
            (vec!["cmd", "/c", "cargo test && pnpm build"], "shells are not allowed"),
            (vec!["PowerShell.exe", "-c", "x"], "shells are not allowed"),
            (vec!["bash", "-lc", "x"], "shells are not allowed"),
            (vec!["C:\\tools\\x.exe"], "bare program name"),
            (vec![], "empty command"),
        ] {
            let mut s = ok.clone();
            s.argv = argv.iter().map(|a| a.to_string()).collect();
            assert!(validate_steps(&[s]).unwrap_err().contains(why), "{argv:?}");
        }
        let mut bad_id = ok.clone();
        bad_id.id = "has space".into();
        assert!(validate_steps(&[bad_id]).is_err());
        assert!(validate_steps(&[ok.clone(), ok.clone()]).unwrap_err().contains("duplicate"));
        let mut esc = ok.clone();
        esc.cwd = "../outside".into();
        assert!(validate_steps(&[esc]).unwrap_err().contains("working directory"));
        let mut t = ok;
        t.timeout_secs = 0;
        assert!(validate_steps(&[t]).is_err());
    }

    #[test]
    fn config_round_trips_and_legacy_empty_json_gets_defaults() {
        let c: VerifyConfig = serde_json::from_str("{}").unwrap();
        assert_eq!((c.steps.len(), c.max_retries), (0, 3));
        let again: VerifyConfig = serde_json::from_str(&serde_json::to_string(&VerifyConfig { steps: default_steps(&conduit_layout()), max_retries: 5 }).unwrap()).unwrap();
        assert_eq!((again.steps.len(), again.max_retries), (4, 5));
        // A user-edited step may omit most fields.
        let min: VerifyStep = serde_json::from_str(r#"{"id":"go","name":"go test","argv":["go","test","./..."]}"#).unwrap();
        assert_eq!((min.cwd.as_str(), min.parser, min.timeout_secs), (".", Parser::Generic, 1200));
        assert_eq!(c.effective_steps(&conduit_layout()).len(), 4);
    }
}
