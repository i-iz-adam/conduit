//! `run_command` (allow-listed argv, no shell) and `run_verify` (the verification gate with a retry budget).

use super::approval::ToolCategory;
use super::fs_tools::require_worktree;
use super::{Preview, Tool, ToolContext, ToolError, ToolRisk};
use crate::db::Database;
use crate::events::EventSink;
use crate::exec::policy::check_agent_argv;
use crate::exec::runner::{ExecService, RunSpec};
use crate::exec::stack::detect_layout;
use crate::router::types::ToolSpec;
use crate::verify::config::validate_steps;
use crate::verify::{format_for_agent, run_verify, VerifyGate, VerifyRequest};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

fn quote(a: &str) -> String {
    if a.is_empty() || a.contains([' ', '\t', '"']) { format!("\"{}\"", a.replace('"', "\\\"")) } else { a.to_string() }
}

pub fn display_argv(argv: &[String]) -> String {
    argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

fn parse_argv(args: &Value) -> Result<Vec<String>, ToolError> {
    let arr = args["argv"].as_array().ok_or_else(|| ToolError("`argv` must be an array of strings, e.g. [\"cargo\",\"test\"] (no shell syntax)".into()))?;
    arr.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| ToolError("every argv item must be a string".into()))).collect()
}

pub struct RunCommand {
    pub exec: Arc<ExecService>,
}

struct Plan {
    argv: Vec<String>,
    cwd: std::path::PathBuf,
    cwd_rel: String,
    timeout: Duration,
}

fn plan(ctx: &ToolContext, args: &Value) -> Result<Plan, ToolError> {
    let (scope, _wt) = require_worktree(ctx)?;
    let argv = parse_argv(args)?;
    check_agent_argv(&argv, &detect_layout(scope.root())).map_err(|e| ToolError(e.0))?;
    let cwd = scope.resolve_existing(args["cwd"].as_str().unwrap_or("."))?;
    if !cwd.is_dir() {
        return Err(ToolError("cwd is not a directory".into()));
    }
    let timeout = Duration::from_secs(args["timeout_secs"].as_u64().unwrap_or(600).clamp(5, 1800));
    Ok(Plan { argv, cwd_rel: scope.rel_display(&cwd), cwd, timeout })
}

#[async_trait]
impl Tool for RunCommand {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "run_command".into(),
            description: "Run a command in the active worktree as an argv array, with NO shell (no &&, pipes or redirects; make separate calls). Allowed: cargo (check, test, build, clippy, fmt, doc, metadata, tree), pnpm (typecheck, build, test, lint, run <script>, install --frozen-lockfile), node <script>, and read-only git (status, diff, log, show, ls-files, rev-parse, grep, branch --show-current). Optional cwd (relative folder) and timeout_secs (5-1800, default 600). Needs the user's approval.".into(),
            parameters: json!({"type":"object","properties":{"argv":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"},"timeout_secs":{"type":"integer"}},"required":["argv"]}),
        }
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Terminal
    }
    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let p = plan(ctx, args)?;
        let cmd = display_argv(&p.argv);
        Ok(Preview {
            summary: format!("{cmd}  (in {})", p.cwd_rel),
            detail: json!({"kind": "command", "argv": p.argv, "display": cmd, "cwd": p.cwd_rel, "timeoutSecs": p.timeout.as_secs()}),
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let p = plan(ctx, &args)?;
        let run_id = uuid::Uuid::new_v4().to_string();
        let mut spec = RunSpec::new(display_argv(&p.argv), p.argv.clone(), p.cwd);
        spec.timeout = p.timeout;
        spec.env = self.exec.env_for(&p.argv[0], ctx.workspace_id.as_deref());
        let r = self.exec.run(&run_id, spec, None).await;
        let head = format!("$ {}  (cwd: {})", display_argv(&p.argv), p.cwd_rel);
        if let Some(e) = &r.error {
            return Err(ToolError(format!("{head}\n{e}")));
        }
        let status = if r.timed_out { format!("TIMED OUT after {}s (process tree killed)", p.timeout.as_secs()) } else if r.cancelled { "CANCELLED".into() } else { format!("exit code {}", r.exit_code.map(|c| c.to_string()).unwrap_or("?".into())) };
        let mut out = format!("{head}\n{status}, {:.1}s\n", r.duration_ms as f64 / 1000.0);
        if !r.stdout.trim().is_empty() {
            out.push_str(&format!("--- stdout ---\n{}\n", r.stdout.trim_end()));
        }
        if !r.stderr.trim().is_empty() {
            out.push_str(&format!("--- stderr ---\n{}\n", r.stderr.trim_end()));
        }
        if r.truncated_bytes > 0 {
            out.push_str(&format!("[{} bytes of the middle of the output were omitted]\n", r.truncated_bytes));
        }
        if r.success() { Ok(out) } else { Err(ToolError(out)) }
    }
}

pub struct RunVerify {
    pub db: Arc<Database>,
    pub exec: Arc<ExecService>,
    pub gate: Arc<VerifyGate>,
    pub sink: Arc<dyn EventSink>,
}

impl RunVerify {
    fn steps(&self, ctx: &ToolContext, include_build: bool) -> Result<(String, Vec<crate::verify::config::VerifyStep>, u32), ToolError> {
        let (scope, _wt) = require_worktree(ctx)?;
        let ws = ctx.workspace_id.clone().ok_or_else(|| ToolError("no workspace is open".into()))?;
        let cfg = self.db.get_verify_config(&ws).map_err(|e| ToolError(e.to_string()))?;
        let steps = cfg.effective_steps(&detect_layout(scope.root()));
        validate_steps(&steps).map_err(|e| ToolError(format!("verification config is invalid: {e}")))?;
        let _ = include_build;
        Ok((ws, steps, cfg.max_retries))
    }
}

#[async_trait]
impl Tool for RunVerify {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "run_verify".into(),
            description: "Run the workspace's verification gate (cargo check, cargo test, pnpm typecheck; set include_build=true to also run the build) inside the active worktree. Returns structured errors with file:line. After a failure, fix the errors and call it again; the number of retries is limited. Needs the user's approval.".into(),
            parameters: json!({"type":"object","properties":{"include_build":{"type":"boolean"}}}),
        }
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Terminal
    }
    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let include_build = args["include_build"].as_bool().unwrap_or(false);
        let (_ws, steps, max) = self.steps(ctx, include_build)?;
        let (scope, _) = require_worktree(ctx)?;
        if self.gate.is_exhausted(scope.root(), max) {
            return Err(ToolError("the verification retry budget for this task is used up. Stop, summarise what still fails and what you tried, and wait for the user.".into()));
        }
        let shown: Vec<Value> = steps.iter().filter(|s| include_build || !s.build_only).map(|s| json!({"name": s.name, "argv": s.argv, "cwd": s.cwd})).collect();
        if shown.is_empty() {
            return Err(ToolError("no verification steps are configured or detected for this workspace".into()));
        }
        Ok(Preview { summary: format!("verify: {}", shown.iter().filter_map(|s| s["name"].as_str()).collect::<Vec<_>>().join(", ")), detail: json!({"kind": "verify", "steps": shown, "includeBuild": include_build}) })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let include_build = args["include_build"].as_bool().unwrap_or(false);
        let (ws, steps, max) = self.steps(ctx, include_build)?;
        let (scope, _) = require_worktree(ctx)?;
        let root = scope.root().to_path_buf();
        let mut rep = run_verify(&self.exec, self.sink.as_ref(), VerifyRequest { worktree: &root, steps, include_build, workspace_id: Some(&ws), cancel: None }).await;
        self.gate.record(&root, max, &mut rep);
        let text = format_for_agent(&rep);
        if rep.ok { Ok(text) } else { Err(ToolError(text)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::WorktreeCtx;
    use crate::events::CollectSink;
    use std::path::Path;

    fn setup() -> (std::path::PathBuf, ToolContext, Arc<ExecService>) {
        let d = std::env::temp_dir().join(format!("conduit-cmd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
        std::fs::write(d.join("package.json"), r#"{"scripts":{"typecheck":"tsc","build":"vite build"}}"#).unwrap();
        let ctx = ToolContext { workspace_id: Some("w".into()), root: Some(d.clone()), worktree: Some(WorktreeCtx { id: "wt".into(), branch: "conduit/issue-1".into(), base_sha: "s".into() }), run_id: None };
        (d, ctx, Arc::new(ExecService::new(Arc::new(CollectSink::default()), None)))
    }

    #[test]
    fn display_quotes_arguments_with_spaces() {
        assert_eq!(display_argv(&["cargo".into(), "test".into(), "my test".into()]), "cargo test \"my test\"");
    }

    #[test]
    fn run_command_validation_happens_in_prepare() {
        let (d, ctx, exec) = setup();
        let t = RunCommand { exec };
        let ok = t.prepare(&json!({"argv":["cargo","test"]}), &ctx).unwrap();
        assert_eq!(ok.detail["kind"], "command");
        assert!(ok.summary.starts_with("cargo test"));
        for bad in [json!({"argv":["bash","-c","ls"]}), json!({"argv":["cargo","install","x"]}), json!({"argv":"cargo test"}), json!({"argv":["cargo","test","--manifest-path=../x/Cargo.toml"]}), json!({"argv":["git","status"],"cwd":"../.."}), json!({"argv":["git","status"],"cwd":".git"}), json!({"argv":[]})] {
            assert!(t.prepare(&bad, &ctx).is_err(), "{bad}");
        }
        let main_tree = ToolContext { worktree: None, ..ctx };
        assert!(t.prepare(&json!({"argv":["git","status"]}), &main_tree).unwrap_err().0.contains("no worktree is active"));
        let _ = Path::new(&d);
    }

    #[tokio::test]
    async fn run_command_reports_exit_codes_as_tool_errors_and_success_as_ok() {
        let (d, ctx, exec) = setup();
        // `git` is allow-listed and exists in the sandbox.
        crate::git::worktree::testutil::sh_git(&d, &["init", "-q", "-b", "conduit/issue-1"]);
        let t = RunCommand { exec };
        let ok = t.execute(json!({"argv":["git","branch","--show-current"]}), &ctx).await.unwrap();
        assert!(ok.contains("exit code 0") && ok.contains("conduit/issue-1"), "{ok}");
        let bad = t.execute(json!({"argv":["git","show","nonexistent-ref"]}), &ctx).await.unwrap_err().0;
        assert!(bad.contains("--- stderr ---") && !bad.contains("exit code 0"), "{bad}");
    }
}
