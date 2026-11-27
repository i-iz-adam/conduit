//! The verification gate: run the workspace's steps in a worktree, return structured errors, and
//! enforce the agent's retry budget.

pub mod config;
pub mod parse;

use crate::events::EventSink;
use crate::exec::runner::{CancelToken, ExecService, RunSpec};
use crate::scope::{display_path, Scope};
use config::{Parser, VerifyStep};
use parse::{parse_cargo_json, parse_cargo_test, parse_tsc, tail_lines, Diagnostic, Severity};
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Passed,
    Failed,
    Skipped,
    TimedOut,
    Cancelled,
    /// Could not run at all (program missing, precondition unmet).
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    pub id: String,
    pub name: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub status: StepStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub errors: Vec<Diagnostic>,
    pub error_count: u32,
    pub warning_count: u32,
    pub tail: Option<String>,
    pub note: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub verify_id: String,
    pub ok: bool,
    pub steps: Vec<StepResult>,
    /// 1-based count of agent verification runs since the budget was last reset (0 for user-initiated runs).
    pub attempt: u32,
    pub max_retries: u32,
    pub exhausted: bool,
}

const MAX_ERRORS_KEPT: usize = 60;

/// `cargo` steps need machine-readable diagnostics; inject the flag before any `--`.
pub fn effective_argv(step: &VerifyStep) -> Vec<String> {
    let mut argv = step.argv.clone();
    if matches!(step.parser, Parser::Cargo | Parser::CargoTest) && !argv.iter().any(|a| a.starts_with("--message-format")) {
        let at = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
        argv.insert(at, "--message-format=json".into());
    }
    argv
}

/// Worktree-relative path for display: compiler paths are relative to the step's cwd.
fn rel_to_root(root: &Path, cwd: &str, file: &str) -> String {
    let f = file.replace('\\', "/");
    let abs_like = f.starts_with('/') || f.as_bytes().get(1) == Some(&b':');
    if abs_like {
        let r = crate::scope::strip_verbatim(&root.to_string_lossy()).replace('\\', "/");
        return f.strip_prefix(&format!("{r}/")).unwrap_or(&f).to_string();
    }
    if cwd == "." || cwd.is_empty() { f } else { format!("{}/{f}", cwd.trim_matches('/')) }
}

pub struct VerifyRequest<'a> {
    pub worktree: &'a Path,
    pub steps: Vec<VerifyStep>,
    pub include_build: bool,
    pub workspace_id: Option<&'a str>,
    pub cancel: Option<CancelToken>,
}

pub async fn run_verify(exec: &ExecService, sink: &dyn EventSink, req: VerifyRequest<'_>) -> VerifyReport {
    let verify_id = uuid::Uuid::new_v4().to_string();
    let steps: Vec<&VerifyStep> = req.steps.iter().filter(|s| req.include_build || !s.build_only).collect();
    sink.emit("verify:started", json!({"verifyId": verify_id, "steps": steps.iter().map(|s| json!({"id": s.id, "name": s.name})).collect::<Vec<_>>()}));

    let scope = Scope::new(req.worktree);
    let mut results: Vec<StepResult> = vec![];
    let mut failed_groups: HashSet<String> = HashSet::new();
    let mut stop = false;

    for (i, step) in steps.iter().enumerate() {
        let mut r = StepResult {
            id: step.id.clone(), name: step.name.clone(), argv: effective_argv(step), cwd: step.cwd.clone(), status: StepStatus::Skipped,
            exit_code: None, duration_ms: 0, errors: vec![], error_count: 0, warning_count: 0, tail: None, note: None, run_id: None,
        };
        if stop {
            r.note = Some("skipped: verification was cancelled".into());
        } else if !step.group.is_empty() && failed_groups.contains(&step.group) {
            r.note = Some(format!("skipped: an earlier `{}` step failed; fix that first", step.group));
        } else {
            match scope.as_ref().map_err(|e| e.to_string()).and_then(|s| s.resolve_existing(&step.cwd).map_err(|e| format!("working directory `{}`: {e}", step.cwd))) {
                Err(e) => {
                    r.status = StepStatus::Error;
                    r.note = Some(e);
                }
                Ok(cwd) => {
                    let missing = step.requires.as_ref().filter(|p| !cwd.join(p).exists());
                    if let Some(p) = missing {
                        r.status = StepStatus::Error;
                        r.note = Some(format!("`{p}` is missing in {}. Run `pnpm install --frozen-lockfile` in the worktree first", step.cwd));
                    } else {
                        let run_id = format!("{verify_id}-{i}");
                        let mut spec = RunSpec::new(step.name.clone(), r.argv.clone(), cwd);
                        spec.timeout = Duration::from_secs(step.timeout_secs);
                        spec.max_output_bytes = 4 << 20;
                        spec.env = exec.env_for(&step.argv[0], req.workspace_id);
                        r.run_id = Some(run_id.clone());
                        let out = exec.run(&run_id, spec, req.cancel.clone()).await;
                        r.exit_code = out.exit_code;
                        r.duration_ms = out.duration_ms;
                        let both = format!("{}\n{}", out.stdout, out.stderr);
                        let diags: Vec<Diagnostic> = match step.parser {
                            Parser::Cargo => parse_cargo_json(&out.stdout),
                            Parser::CargoTest => {
                                let mut d = parse_cargo_json(&out.stdout);
                                if !d.iter().any(|x| x.severity == Severity::Error) {
                                    d.extend(parse_cargo_test(&both));
                                }
                                d
                            }
                            Parser::Tsc => parse_tsc(&both),
                            Parser::Generic => vec![],
                        };
                        r.warning_count = diags.iter().filter(|d| d.severity == Severity::Warning).count() as u32;
                        let mut errors: Vec<Diagnostic> = diags.into_iter().filter(|d| d.severity == Severity::Error).collect();
                        r.error_count = errors.len() as u32;
                        errors.truncate(MAX_ERRORS_KEPT);
                        for e in &mut errors {
                            if let Some(f) = &e.file {
                                e.file = Some(rel_to_root(req.worktree, &step.cwd, f));
                            }
                        }
                        r.errors = errors;
                        r.status = if let Some(e) = &out.error {
                            r.note = Some(e.clone());
                            StepStatus::Error
                        } else if out.cancelled {
                            stop = true;
                            StepStatus::Cancelled
                        } else if out.timed_out {
                            r.note = Some(format!("timed out after {}s", step.timeout_secs));
                            StepStatus::TimedOut
                        } else if out.exit_code == Some(0) {
                            StepStatus::Passed
                        } else {
                            StepStatus::Failed
                        };
                        if r.status != StepStatus::Passed {
                            // Always give the agent something to read, even when no parser matched.
                            // cargo's JSON stream is noise for a human or a model; keep only the readable lines.
                            let readable = if matches!(step.parser, Parser::Cargo | Parser::CargoTest) {
                                both.lines().filter(|l| !l.trim_start().starts_with('{')).collect::<Vec<_>>().join("\n")
                            } else {
                                both.clone()
                            };
                            r.tail = Some(tail_lines(&readable, 40)).filter(|t| !t.is_empty());
                        }
                    }
                }
            }
            if matches!(r.status, StepStatus::Failed | StepStatus::TimedOut | StepStatus::Error) && !step.group.is_empty() {
                failed_groups.insert(step.group.clone());
            }
        }
        sink.emit("verify:step", json!({"verifyId": verify_id, "step": r}));
        results.push(r);
    }

    let ok = !results.is_empty() && results.iter().all(|r| matches!(r.status, StepStatus::Passed | StepStatus::Skipped)) && results.iter().any(|r| r.status == StepStatus::Passed);
    let report = VerifyReport { verify_id, ok, steps: results, attempt: 0, max_retries: 0, exhausted: false };
    sink.emit("verify:finished", json!({"report": report}));
    report
}

/// Compact text for the model: what failed, where, and how many attempts remain.
pub fn format_for_agent(rep: &VerifyReport) -> String {
    let mut s = String::new();
    if rep.steps.is_empty() {
        return "No verification steps are configured or detected for this workspace (needs Cargo.toml and/or a package.json with a `typecheck` script).".into();
    }
    s.push_str(if rep.ok { "VERIFY PASSED" } else { "VERIFY FAILED" });
    if rep.attempt > 0 {
        s.push_str(&format!(" (attempt {} of {})", rep.attempt, rep.max_retries + 1));
    }
    s.push('\n');
    let mut budget = 9000usize;
    for st in &rep.steps {
        let secs = st.duration_ms as f64 / 1000.0;
        let line = match st.status {
            StepStatus::Passed => format!("PASS {} ({secs:.1}s{})", st.name, if st.warning_count > 0 { format!(", {} warnings", st.warning_count) } else { String::new() }),
            StepStatus::Skipped => format!("SKIP {} - {}", st.name, st.note.clone().unwrap_or_default()),
            StepStatus::Failed => format!("FAIL {} - {} errors (exit {})", st.name, st.error_count, st.exit_code.map(|c| c.to_string()).unwrap_or("?".into())),
            StepStatus::TimedOut => format!("FAIL {} - {}", st.name, st.note.clone().unwrap_or_default()),
            StepStatus::Cancelled => format!("CANCELLED {}", st.name),
            StepStatus::Error => format!("ERROR {} - {}", st.name, st.note.clone().unwrap_or_default()),
        };
        s.push_str(&line);
        s.push('\n');
        for (n, e) in st.errors.iter().take(25).enumerate() {
            let loc = match (&e.file, e.line) {
                (Some(f), Some(l)) => format!("{f}:{l}{}", e.column.map(|c| format!(":{c}")).unwrap_or_default()),
                (Some(f), None) => f.clone(),
                _ => "(no location)".into(),
            };
            let code = e.code.as_ref().map(|c| format!(" [{c}]")).unwrap_or_default();
            let mut l = format!("  {loc}{code} {}\n", e.message);
            if n < 4 {
                if let Some(d) = &e.detail {
                    l.push_str(&d.lines().take(10).map(|x| format!("    {x}\n")).collect::<String>());
                }
            }
            if budget < l.len() {
                s.push_str("  ... (more errors omitted)\n");
                break;
            }
            budget -= l.len();
            s.push_str(&l);
        }
        if st.error_count as usize > st.errors.len().min(25) {
            s.push_str(&format!("  ... and {} more errors\n", st.error_count as usize - st.errors.len().min(25)));
        }
        if st.errors.is_empty() && !matches!(st.status, StepStatus::Passed | StepStatus::Skipped) {
            if let Some(t) = &st.tail {
                s.push_str(&t.lines().map(|x| format!("  | {x}\n")).collect::<String>());
            }
        }
    }
    if rep.exhausted {
        s.push_str("RETRY BUDGET EXHAUSTED: do not call run_verify again. Stop, summarise what is still failing and what you tried, and wait for the user.\n");
    } else if !rep.ok && rep.attempt > 0 {
        let left = (rep.max_retries + 1).saturating_sub(rep.attempt);
        s.push_str(&format!("Fix the errors above, then call run_verify again. {left} attempt(s) remain.\n"));
    }
    s
}

/// Counts agent verification attempts per worktree. `max_retries` fix-and-retry cycles are allowed after
/// the first failure, so at most `max_retries + 1` runs; a pass or a reset (new user message) starts over.
#[derive(Default)]
pub struct VerifyGate {
    failed: Mutex<HashMap<String, u32>>,
}

impl VerifyGate {
    pub fn new() -> Self {
        Self::default()
    }
    fn key(root: &Path) -> String {
        display_path(root)
    }
    pub fn is_exhausted(&self, root: &Path, max_retries: u32) -> bool {
        self.failed.lock().unwrap().get(&Self::key(root)).copied().unwrap_or(0) > max_retries
    }
    pub fn reset(&self, root: &Path) {
        self.failed.lock().unwrap().remove(&Self::key(root));
    }
    /// Records the outcome and stamps attempt/exhausted onto the report.
    pub fn record(&self, root: &Path, max_retries: u32, rep: &mut VerifyReport) {
        let mut m = self.failed.lock().unwrap();
        let n = m.entry(Self::key(root)).or_insert(0);
        if rep.ok {
            rep.attempt = *n + 1;
            m.remove(&Self::key(root));
        } else {
            *n += 1;
            rep.attempt = *n;
        }
        rep.max_retries = max_retries;
        rep.exhausted = !rep.ok && rep.attempt > max_retries;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::CollectSink;
    use config::VerifyStep;
    use std::sync::Arc;

    fn step(id: &str, argv: &[&str], group: &str) -> VerifyStep {
        VerifyStep { id: id.into(), name: argv.join(" "), argv: argv.iter().map(|s| s.to_string()).collect(), cwd: ".".into(), parser: Parser::Generic, group: group.into(), timeout_secs: 20, build_only: false, requires: None }
    }
    fn tmp() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-verify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    async fn go(steps: Vec<VerifyStep>, build: bool, root: &Path) -> (Arc<CollectSink>, VerifyReport) {
        let sink = Arc::new(CollectSink::default());
        let exec = ExecService::new(sink.clone(), None);
        let rep = run_verify(&exec, sink.as_ref(), VerifyRequest { worktree: root, steps, include_build: build, workspace_id: None, cancel: None }).await;
        (sink, rep)
    }

    #[test]
    fn cargo_steps_get_json_output_before_the_double_dash() {
        let mut s = step("c", &["cargo", "test", "--", "--nocapture"], "rust");
        s.parser = Parser::CargoTest;
        assert_eq!(effective_argv(&s), ["cargo", "test", "--message-format=json", "--", "--nocapture"]);
        s.argv = vec!["cargo".into(), "check".into(), "--message-format=json-diagnostic-short".into()];
        assert_eq!(effective_argv(&s).len(), 3, "an explicit format is respected");
        assert_eq!(effective_argv(&step("g", &["go", "test"], "")), ["go", "test"]);
    }

    #[test]
    fn compiler_paths_become_worktree_relative() {
        assert_eq!(rel_to_root(Path::new("/w"), "src-tauri", "src/main.rs"), "src-tauri/src/main.rs");
        assert_eq!(rel_to_root(Path::new("/w"), ".", "src\\a.rs"), "src/a.rs");
        assert_eq!(rel_to_root(Path::new("/w"), "x", "/w/src-tauri/src/a.rs"), "src-tauri/src/a.rs");
    }

    #[tokio::test]
    async fn pass_fail_skip_and_group_logic() {
        let root = tmp();
        std::fs::write(root.join("note.txt"), "hello").unwrap();
        // a passes; b fails (group g); c is skipped because b failed in its group; d is another group and still runs.
        let steps = vec![step("a", &["ls", "note.txt"], ""), step("b", &["ls", "nope.txt"], "g"), step("c", &["echo", "x"], "g"), step("d", &["echo", "y"], "other")];
        let (sink, rep) = go(steps, false, &root).await;
        let st: Vec<_> = rep.steps.iter().map(|s| s.status).collect();
        assert_eq!(st, [StepStatus::Passed, StepStatus::Failed, StepStatus::Skipped, StepStatus::Passed]);
        assert!(!rep.ok);
        assert!(rep.steps[1].tail.as_deref().unwrap().contains("nope.txt"), "unparsed failures still carry output");
        assert!(rep.steps[2].note.as_deref().unwrap().contains("earlier `g` step failed"));
        assert_eq!(sink.named("verify:step").len(), 4);
        assert_eq!(sink.named("verify:finished")[0]["report"]["ok"], false);
        let text = format_for_agent(&rep);
        assert!(text.starts_with("VERIFY FAILED") && text.contains("FAIL ls nope.txt") && text.contains("SKIP echo x"), "{text}");
    }

    #[tokio::test]
    async fn all_green_and_build_only_steps_run_on_request() {
        let root = tmp();
        let mut build = step("b", &["echo", "building"], "");
        build.build_only = true;
        let steps = vec![step("a", &["echo", "ok"], ""), build];
        let (_s, rep) = go(steps.clone(), false, &root).await;
        assert!(rep.ok && rep.steps.len() == 1);
        let (_s, rep) = go(steps, true, &root).await;
        assert!(rep.ok && rep.steps.len() == 2);
        assert!(format_for_agent(&rep).starts_with("VERIFY PASSED"));
        assert!(!go(vec![], false, &root).await.1.ok, "nothing to run is not a pass");
    }

    #[tokio::test]
    async fn preconditions_missing_programs_timeouts_and_bad_cwd_are_reported() {
        let root = tmp();
        let mut needs = step("n", &["echo", "x"], "node");
        needs.requires = Some("node_modules".into());
        let mut slow = step("s", &["sleep", "30"], "");
        slow.timeout_secs = 1;
        let mut esc = step("e", &["echo", "x"], "");
        esc.cwd = "../outside".into();
        let (_s, rep) = go(vec![needs, step("m", &["no-such-program-zzz"], ""), slow, esc], false, &root).await;
        assert_eq!(rep.steps[0].status, StepStatus::Error);
        assert!(rep.steps[0].note.as_deref().unwrap().contains("pnpm install --frozen-lockfile"));
        assert_eq!(rep.steps[1].status, StepStatus::Error);
        assert!(rep.steps[1].note.as_deref().unwrap().contains("not found on PATH"));
        assert_eq!(rep.steps[2].status, StepStatus::TimedOut);
        assert_eq!(rep.steps[3].status, StepStatus::Error, "cwd escaping the worktree is refused");
    }

    #[tokio::test]
    async fn cargo_diagnostics_are_extracted_end_to_end() {
        // A fake `cargo` on PATH that prints rustc-style JSON, exiting 101.
        let bin = tmp();
        let script = bin.join("cargo");
        std::fs::write(&script, "#!/bin/sh\necho '{\"reason\":\"compiler-message\",\"message\":{\"rendered\":\"error[E0425]: cannot find value `y`\",\"code\":{\"code\":\"E0425\"},\"level\":\"error\",\"message\":\"cannot find value `y` in this scope\",\"spans\":[{\"file_name\":\"src/lib.rs\",\"line_start\":3,\"column_start\":5,\"is_primary\":true}]}}'\nexit 101\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let old = std::env::var("PATH").unwrap();
        std::env::set_var("PATH", format!("{}:{old}", bin.display()));
        let root = tmp();
        std::fs::create_dir_all(root.join("src-tauri")).unwrap();
        let mut s = step("cargo-check", &["cargo", "check"], "rust");
        s.parser = Parser::Cargo;
        s.cwd = "src-tauri".into();
        let (_sink, rep) = go(vec![s], false, &root).await;
        std::env::set_var("PATH", old);
        let st = &rep.steps[0];
        assert_eq!(st.status, StepStatus::Failed);
        assert_eq!((st.error_count, st.exit_code), (1, Some(101)));
        let e = &st.errors[0];
        assert_eq!((e.file.as_deref(), e.line, e.column, e.code.as_deref()), (Some("src-tauri/src/lib.rs"), Some(3), Some(5), Some("E0425")));
        assert!(st.argv.contains(&"--message-format=json".to_string()));
        assert!(format_for_agent(&rep).contains("src-tauri/src/lib.rs:3:5 [E0425] cannot find value"));
    }

    /// Real cargo against a tiny offline crate: proves the parsers match what cargo actually prints.
    /// Skipped (with a note) when cargo is not on PATH.
    #[tokio::test]
    async fn real_cargo_errors_and_test_failures_are_parsed() {
        if crate::exec::resolve::resolve_program("cargo").is_none() {
            eprintln!("skipping: cargo not found on PATH");
            return;
        }
        let root = tmp();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n").unwrap();
        let layout = crate::exec::stack::detect_layout(&root);
        let mut steps = config::default_steps(&layout);
        assert_eq!(steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["cargo-check", "cargo-test"]);
        // `--lib` skips doc-tests, which need a rustdoc matching cargo (not guaranteed in every CI image).
        steps[1].argv.push("--lib".into());
        let ws = std::env::temp_dir().join(format!("conduit-target-{}", uuid::Uuid::new_v4()));
        let sink = Arc::new(CollectSink::default());
        let exec = ExecService::new(sink.clone(), Some(ws));
        let verify = |steps: Vec<VerifyStep>| {
            let (exec, sink, root) = (&exec, sink.clone(), root.clone());
            async move { run_verify(exec, sink.as_ref(), VerifyRequest { worktree: &root, steps, include_build: false, workspace_id: Some("w"), cancel: None }).await }
        };

        // 1. A compile error: reported with file, line, column and code; cargo test is skipped.
        std::fs::write(root.join("src/lib.rs"), "pub fn f() -> i32 {\n    let x: i32 = \"nope\";\n    x\n}\n").unwrap();
        let rep = verify(steps.clone()).await;
        assert!(!rep.ok);
        let check = &rep.steps[0];
        assert_eq!(check.status, StepStatus::Failed, "{check:#?}");
        let e = &check.errors[0];
        assert_eq!((e.file.as_deref(), e.line, e.code.as_deref()), (Some("src/lib.rs"), Some(2), Some("E0308")), "{e:#?}");
        assert_eq!(rep.steps[1].status, StepStatus::Skipped);

        // 2. Compiles but a test fails: the panic location comes through.
        std::fs::write(root.join("src/lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 2), 5);\n    }\n}\n").unwrap();
        let rep = verify(steps.clone()).await;
        assert_eq!(rep.steps[0].status, StepStatus::Passed, "{:#?}", rep.steps[0]);
        let t = &rep.steps[1];
        assert_eq!(t.status, StepStatus::Failed, "{t:#?}");
        let e = &t.errors[0];
        assert_eq!((e.file.as_deref(), e.line), (Some("src/lib.rs"), Some(7)), "{e:#?}");
        assert!(e.message.contains("adds") && e.message.contains("left == right"), "{}", e.message);
        assert!(t.tail.as_deref().unwrap_or("").lines().all(|l| !l.starts_with('{')), "tail must not contain cargo's JSON stream");

        // 3. Fixed: everything passes.
        std::fs::write(root.join("src/lib.rs"), "pub fn add(a: i32, b: i32) -> i32 { a + b }\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(2, 2), 4);\n    }\n}\n").unwrap();
        let rep = verify(steps).await;
        assert!(rep.ok, "{:#?}", rep.steps);
    }

    fn failing() -> VerifyReport {
        VerifyReport { verify_id: "v".into(), ok: false, steps: vec![], attempt: 0, max_retries: 0, exhausted: false }
    }

    #[test]
    fn retry_budget_is_max_retries_plus_the_first_attempt_and_resets() {
        let (gate, root) = (VerifyGate::new(), Path::new("/w/issue-1"));
        let mut seen = vec![];
        for _ in 0..4 {
            assert!(!gate.is_exhausted(root, 3) || seen.len() == 4);
            let mut r = failing();
            gate.record(root, 3, &mut r);
            seen.push((r.attempt, r.exhausted));
        }
        assert_eq!(seen, [(1, false), (2, false), (3, false), (4, true)]);
        assert!(gate.is_exhausted(root, 3));
        gate.reset(root);
        assert!(!gate.is_exhausted(root, 3));
        // A pass clears the counter.
        let mut r = failing();
        gate.record(root, 3, &mut r);
        let mut pass = VerifyReport { ok: true, ..failing() };
        gate.record(root, 3, &mut pass);
        assert_eq!((pass.attempt, pass.exhausted), (2, false));
        let mut again = failing();
        gate.record(root, 3, &mut again);
        assert_eq!(again.attempt, 1);
        // Worktrees are independent.
        assert!(!gate.is_exhausted(Path::new("/w/issue-2"), 0));
    }
}
