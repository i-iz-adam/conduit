//! Slice 6: the issue-to-PR loop.
//!
//! ```text
//! queued -> preparing (issue, worktree, deps) -> implementing (agent, 25 turns) -> verifying (gate, self-fix rounds)
//!        -> committing -> pushing -> opening_pr -> done            (attention / failed / cancelled / interrupted)
//! ```
//!
//! Safety properties (all covered by tests in `tests.rs`):
//! * the agent only ever sees the worktree and never gets `git_push` / `github_open_pr`; those steps are performed by
//!   this module through the same approval path as every other external write (tier policy, approval card, audit);
//! * nothing is pushed or opened unless the verification gate is green;
//! * idempotent: one `issue_runs` row per (workspace, issue), one worktree, one branch, and an existing open pull
//!   request for the branch is adopted instead of duplicated;
//! * survives a restart: active rows become `interrupted` at startup and `resume` continues from what exists on disk
//!   (changes, commits, pushed branch, PR); nothing restarts by itself.

pub mod poller;
pub mod preview;
pub mod prompt;
pub mod sync;
#[cfg(test)]
mod tests;

use crate::agent::approval::{Approver, AuditSink, PolicySource};
use crate::agent::git_tools::GitCommit;
use crate::agent::push_tools::{GitPush, GithubOpenPr, Pusher, TOOL_OPEN_PR, TOOL_PUSH};
use crate::agent::{execute_call, run_agent, AgentConfig, AgentEvent, LlmBackend, StopReason, Tool, ToolContext, ToolRegistry, WorktreeCtx};
use crate::cards::{Card, CardBus, CardInput, CardOrigin, CardStatus};
use crate::connectors::github::{GithubApi, PullSummary, RepoRef};
use crate::connectors::{ConnectorRegistry, GITHUB};
use crate::db::{Database, IssueRunRow, RunPatch, Workspace, WorktreeRow};
use crate::events::EventSink;
use crate::exec::runner::{ExecService, RunSpec};
use crate::exec::stack::detect_layout;
use crate::git::cli::{git, git_probe};
use crate::git::status::{status, EntryKind};
use crate::git::worktree::{branch_for, create_worktree, detect_default_branch};
use crate::router::select::AutoMode;
use crate::router::types::{ChatMessage, ToolCall};
use crate::verify::config::validate_steps;
use crate::verify::{format_for_agent, run_verify, StepStatus, VerifyGate, VerifyReport, VerifyRequest};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// Turns for the first implementation pass and for each self-fix / review round.
pub const IMPLEMENT_TURNS: usize = crate::agent::MAX_TURNS;
pub const FIX_TURNS: usize = 15;

pub mod phase {
    pub const QUEUED: &str = "queued";
    pub const PREPARING: &str = "preparing";
    pub const IMPLEMENTING: &str = "implementing";
    pub const VERIFYING: &str = "verifying";
    pub const COMMITTING: &str = "committing";
    pub const PUSHING: &str = "pushing";
    pub const OPENING_PR: &str = "opening_pr";
    pub const ADDRESSING: &str = "addressing";
    pub const DONE: &str = "done";
    pub const MERGED: &str = "merged";
    pub const ATTENTION: &str = "attention";
    pub const FAILED: &str = "failed";
    pub const CANCELLED: &str = "cancelled";
}

pub struct PipelineDeps {
    pub db: Arc<Database>,
    pub connectors: Arc<ConnectorRegistry>,
    pub backend: Arc<dyn LlmBackend>,
    /// The full tool registry; runs use it minus the push / open-PR tools.
    pub tools: ToolRegistry,
    pub exec: Arc<ExecService>,
    pub gate: Arc<VerifyGate>,
    pub index: Arc<crate::index::IndexService>,
    pub events: Arc<dyn EventSink>,
    pub approver: Arc<dyn Approver>,
    pub policy: Arc<dyn PolicySource>,
    pub audit: Arc<dyn AuditSink>,
    pub pusher: Arc<dyn Pusher>,
    /// Where the finished pull request appears as a card (`None` in headless tests).
    pub cards: Option<Arc<CardBus>>,
}

/// Why a run stopped without finishing. `Attention` = a person must decide (resume continues); `Fail` = it broke.
#[derive(Debug)]
pub enum Stop {
    Attention(String),
    Fail(String),
}

fn fail<E: std::fmt::Display>(e: E) -> Stop {
    Stop::Fail(e.to_string())
}

#[derive(Clone, Copy)]
enum Job {
    Issue,
    Review(u64),
}

pub struct PipelineService {
    pub(crate) deps: Arc<PipelineDeps>,
    sem: Arc<Semaphore>,
    running: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl PipelineService {
    pub fn new(deps: PipelineDeps) -> Arc<Self> {
        Arc::new(Self { deps: Arc::new(deps), sem: Arc::new(Semaphore::new(1)), running: Mutex::new(HashMap::new()) })
    }

    /// App start: runs that were active when the app closed become `interrupted` (never restarted automatically).
    pub fn recover(&self) -> usize {
        let n = self.deps.db.run_interrupt_active().unwrap_or(0);
        if n > 0 {
            self.deps.events.emit("pipeline:changed", json!({}));
        }
        n
    }

    pub fn is_running(&self, run_id: &str) -> bool {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).get(run_id).map(|h| !h.is_finished()).unwrap_or(false)
    }

    /// Starts (or re-finds) the run for an issue. Idempotent: a second call for the same issue returns the same run
    /// and never starts a second agent.
    pub async fn start(self: &Arc<Self>, workspace_id: &str, issue: u64, alias: Option<&str>, trigger: &str) -> Result<IssueRunRow, String> {
        if issue == 0 {
            return Err("issue number must be 1 or more".into());
        }
        let d = self.deps.clone();
        let (ws, alias_owned) = (workspace_id.to_string(), alias.map(str::to_string));
        let instance = tokio::task::spawn_blocking(move || -> Result<_, String> {
            let inst = d.connectors.resolve_instance(&ws, GITHUB, alias_owned.as_deref()).map_err(|e| e.to_string())?;
            d.connectors.repo_for(&ws).map_err(|e| e.to_string())?;
            Ok(inst)
        })
        .await
        .map_err(|e| e.to_string())??;
        let (row, _) = self.deps.db.run_ensure(workspace_id, issue as i64, Some(&instance.id), trigger, "").map_err(|e| e.to_string())?;
        if self.is_running(&row.id) {
            return Ok(row);
        }
        if matches!(row.phase.as_str(), phase::DONE | phase::MERGED) && row.pr_number.is_some() {
            return Ok(row);
        }
        let row = self.deps.db.run_patch(&row.id, &RunPatch { instance_id: Some(instance.id.clone()), ..RunPatch::phase(phase::QUEUED, "Waiting for its turn") }).map_err(|e| e.to_string())?;
        self.publish(&row);
        self.spawn(row.id.clone(), Job::Issue);
        Ok(row)
    }

    /// Continues an interrupted / failed / needs-attention run from what exists on disk and on GitHub.
    pub async fn resume(self: &Arc<Self>, run_id: &str) -> Result<IssueRunRow, String> {
        let row = self.deps.db.run_get(run_id).map_err(|e| e.to_string())?.ok_or("unknown run")?;
        if self.is_running(run_id) {
            return Ok(row);
        }
        if matches!(row.phase.as_str(), phase::DONE | phase::MERGED) {
            return Err("this run is finished; use Address Review Comments on its pull request, or open the pull request".into());
        }
        let row = self.deps.db.run_patch(run_id, &RunPatch::phase(phase::QUEUED, "Waiting for its turn")).map_err(|e| e.to_string())?;
        self.publish(&row);
        self.spawn(row.id.clone(), Job::Issue);
        Ok(row)
    }

    /// "Address Review Comments": reopens the same worktree of the run that opened this pull request.
    pub async fn address_review(self: &Arc<Self>, workspace_id: &str, pr: u64, alias: Option<&str>) -> Result<IssueRunRow, String> {
        let d = &self.deps;
        let row = match d.db.run_for_pr(workspace_id, pr as i64).map_err(|e| e.to_string())? {
            Some(r) => r,
            None => {
                // The run row may predate the PR number being stored; fall back to the branch name on GitHub.
                let g = d.connectors.github_for(workspace_id, alias).await.map_err(|e| e.to_string())?;
                let p = g.api.get_pull(&g.repo, pr).await.map_err(|e| e.to_string())?;
                let n: i64 = p.head_ref.strip_prefix(crate::git::worktree::BRANCH_PREFIX).and_then(|s| s.strip_prefix("issue-")).and_then(|s| s.parse().ok()).ok_or("this pull request was not opened by Conduit, so there is no worktree to reopen")?;
                d.db.run_for_issue(workspace_id, n).map_err(|e| e.to_string())?.ok_or("this pull request was not opened by Conduit, so there is no worktree to reopen")?
            }
        };
        if self.is_running(&row.id) {
            return Err("this pull request is already being worked on".into());
        }
        let wt = row.worktree_id.as_deref().and_then(|id| d.db.get_worktree_row(id).ok().flatten()).filter(|w| Path::new(&w.path).is_dir());
        if wt.is_none() {
            return Err("the worktree of this pull request no longer exists. Re-create it from the Director view (same issue number) and try again".into());
        }
        let row = d.db.run_patch(&row.id, &RunPatch { pr: Some((pr as i64, row.pr_url.clone())), ..RunPatch::phase(phase::QUEUED, "Waiting to address review comments") }).map_err(|e| e.to_string())?;
        self.publish(&row);
        self.spawn(row.id.clone(), Job::Review(pr));
        Ok(row)
    }

    /// Stops a run. Whatever it was executing (agent turn, cargo, pnpm) is killed with it.
    pub fn cancel(&self, run_id: &str) -> bool {
        let handle = self.running.lock().unwrap_or_else(|e| e.into_inner()).remove(run_id);
        let had = handle.is_some();
        if let Some(h) = handle {
            h.abort();
        }
        if let Ok(Some(r)) = self.deps.db.run_get(run_id) {
            if crate::db::ACTIVE_PHASES.contains(&r.phase.as_str()) {
                if let Ok(row) = self.deps.db.run_patch(run_id, &RunPatch::phase(phase::CANCELLED, "Stopped by you. The worktree is untouched; Resume continues.")) {
                    self.publish(&row);
                }
                return true;
            }
        }
        had
    }

    fn publish(&self, row: &IssueRunRow) {
        self.deps.events.emit("pipeline:update", json!({ "run": row }));
    }

    fn spawn(self: &Arc<Self>, run_id: String, job: Job) {
        let me = self.clone();
        let id = run_id.clone();
        // The lock is held across `spawn` + `insert` (no await in between) so a very fast task cannot remove its own
        // entry before it has been inserted.
        let mut map = self.running.lock().unwrap_or_else(|e| e.into_inner());
        let handle = tokio::spawn(async move {
            let _permit = me.sem.clone().acquire_owned().await;
            let d = me.deps.clone();
            let id2 = id.clone();
            // Inner task: a panic becomes a `failed` run instead of a row stuck in "implementing" forever.
            let mut inner = AbortOnDrop(tokio::spawn(async move { drive(&d, &id2, job).await }));
            if let Err(e) = (&mut inner.0).await {
                if e.is_panic() {
                    set(&me.deps, &id, phase::FAILED, "internal error (a bug in Conduit); see the log");
                }
            }
            me.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        });
        map.insert(run_id, handle);
    }
}

// ------------------------------------------------------------------ plumbing

fn set(d: &PipelineDeps, id: &str, ph: &str, detail: &str) -> Option<IssueRunRow> {
    let row = d.db.run_patch(id, &RunPatch::phase(ph, detail)).ok()?;
    let _ = d.db.run_log(id, &format!("{ph}: {detail}"));
    d.events.emit("pipeline:update", json!({ "run": row }));
    Some(row)
}

fn patch(d: &PipelineDeps, id: &str, p: RunPatch) -> Result<IssueRunRow, Stop> {
    let row = d.db.run_patch(id, &p).map_err(fail)?;
    d.events.emit("pipeline:update", json!({ "run": row }));
    Ok(row)
}

fn note(d: &PipelineDeps, id: &str, msg: &str) {
    let _ = d.db.run_log(id, msg);
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Stop> {
    tokio::task::spawn_blocking(f).await.map_err(|e| Stop::Fail(format!("background task failed: {e}")))
}

async fn drive(d: &Arc<PipelineDeps>, id: &str, job: Job) {
    let res = match job {
        Job::Issue => issue_job(d, id).await,
        Job::Review(pr) => review_job(d, id, pr).await,
    };
    match res {
        Ok(()) => {}
        Err(Stop::Attention(m)) => {
            set(d, id, phase::ATTENTION, &m);
        }
        Err(Stop::Fail(m)) => {
            set(d, id, phase::FAILED, &crate::index::redact::redact(&m));
        }
    }
}

struct Rc {
    run_id: String,
    ws: Workspace,
    wt: WorktreeRow,
    alias: Option<String>,
}

impl Rc {
    fn root(&self) -> PathBuf {
        PathBuf::from(&self.wt.path)
    }
    fn tool_ctx(&self) -> ToolContext {
        ToolContext {
            workspace_id: Some(self.ws.id.clone()),
            root: Some(self.root()),
            worktree: Some(WorktreeCtx { id: self.wt.id.clone(), branch: self.wt.branch.clone(), base_sha: self.wt.base_sha.clone() }),
            run_id: Some(self.run_id.clone()),
        }
    }
}

/// Conversation state carried between the first pass, self-fix rounds and review rounds.
#[derive(Default)]
struct Progress {
    messages: Vec<ChatMessage>,
    summary: String,
    verification: Vec<String>,
}

async fn agent_round(d: &PipelineDeps, rc: &Rc, messages: Vec<ChatMessage>, turns: usize) -> Result<(Vec<ChatMessage>, String), Stop> {
    let registry = d.tools.without(&[TOOL_PUSH, TOOL_OPEN_PR, "github_create_issues", "github_comment"]);
    let cfg = AgentConfig { mode: AutoMode::Coding, pin: crate::router::Pin::for_pipeline(&d.db), max_turns: turns, max_tokens: None, approver: Some(d.approver.clone()), policy: Some(d.policy.clone()), audit: Some(d.audit.clone()), cards: None };
    let ctx = rc.tool_ctx();
    let (events, db, rid) = (d.events.clone(), d.db.clone(), rc.run_id.clone());
    let emit = move |ev: AgentEvent| {
        if let AgentEvent::ToolCall { name, .. } = &ev {
            let _ = db.run_log(&rid, &format!("tool: {name}"));
        }
        events.emit("pipeline:event", json!({ "runId": rid, "event": ev }));
    };
    let out = run_agent(d.backend.as_ref(), &registry, &cfg, messages, &ctx, &emit).await.map_err(|e| Stop::Fail(format!("the model call failed: {e}")))?;
    let total = d.db.run_get(&rc.run_id).ok().flatten().map(|r| r.turns).unwrap_or(0) + out.turns as i64;
    patch(d, &rc.run_id, RunPatch { turns: Some(total), ..Default::default() })?;
    if out.stop == StopReason::TurnCap {
        note(d, &rc.run_id, &format!("the agent used all {turns} turns of this round"));
    }
    Ok((out.messages, out.final_text))
}

/// One approval-gated action through the normal tool path: tier policy, approval card, audit. Denied = a person must
/// decide (`Attention`), anything else that fails is a `Fail`.
async fn gated(d: &PipelineDeps, rc: &Rc, tool: Arc<dyn Tool>, name: &str, args: serde_json::Value) -> Result<String, Stop> {
    let cfg = AgentConfig { approver: Some(d.approver.clone()), policy: Some(d.policy.clone()), audit: Some(d.audit.clone()), ..Default::default() };
    let call = ToolCall { id: uuid::Uuid::new_v4().to_string(), name: name.into(), arguments: args, meta: None };
    let (events, rid) = (d.events.clone(), rc.run_id.clone());
    let emit = move |ev: AgentEvent| events.emit("pipeline:event", json!({ "runId": rid, "event": ev }));
    let (ok, out, _) = execute_call(&tool, &call, &cfg, &rc.tool_ctx(), &emit).await;
    if ok {
        Ok(out)
    } else if out.starts_with("denied") {
        Err(Stop::Attention(format!("{name} was not allowed: {out} Resume to ask again.")))
    } else {
        Err(Stop::Fail(format!("{name}: {out}")))
    }
}

/// `(uncommitted files, commits ahead of the base)`.
async fn wt_state(root: PathBuf, base_sha: String) -> Result<(usize, usize), Stop> {
    blocking(move || {
        let dirty = status(&root).map(|s| s.entries.iter().filter(|e| e.kind != EntryKind::Ignored).count()).unwrap_or(0);
        let ahead = git(&root, &["rev-list", "--count", &format!("{base_sha}..HEAD")]).ok().and_then(|c| c.parse().ok()).unwrap_or(0);
        (dirty, ahead)
    })
    .await
}

fn verification_lines(rep: &VerifyReport) -> Vec<String> {
    rep.steps
        .iter()
        .map(|s| match s.status {
            StepStatus::Passed => format!("✓ {} ({:.1}s)", s.name, s.duration_ms as f64 / 1000.0),
            StepStatus::Skipped => format!("– {} (skipped)", s.name),
            _ => format!("✗ {}", s.name),
        })
        .collect()
}

// ------------------------------------------------------------------ the verification gate with self-fix rounds

async fn verify_loop(d: &PipelineDeps, rc: &Rc, prog: &mut Progress, base_prompt: &str) -> Result<(), Stop> {
    let cfg = d.db.get_verify_config(&rc.ws.id).map_err(fail)?;
    let root = rc.root();
    let steps = cfg.effective_steps(&detect_layout(&root));
    validate_steps(&steps).map_err(Stop::Fail)?;
    d.gate.reset(&root);
    let mut round = 0u32;
    loop {
        set(d, &rc.run_id, phase::VERIFYING, &format!("Verification run {}", round + 1));
        let mut rep = run_verify(&d.exec, d.events.as_ref(), VerifyRequest { worktree: &root, steps: steps.clone(), include_build: true, workspace_id: Some(&rc.ws.id), cancel: None }).await;
        d.gate.record(&root, cfg.max_retries, &mut rep);
        patch(d, &rc.run_id, RunPatch { attempts: Some(d.db.run_get(&rc.run_id).ok().flatten().map(|r| r.attempts).unwrap_or(0) + 1), ..Default::default() })?;
        if rep.steps.is_empty() {
            return Err(Stop::Attention("No verification steps are configured or detected for this workspace, so Conduit will not open a pull request blindly. Configure them in the Director view (Verification), then Resume.".into()));
        }
        prog.verification = verification_lines(&rep);
        if rep.ok {
            note(d, &rc.run_id, "verification passed");
            return Ok(());
        }
        let first = rep.steps.iter().find(|s| !matches!(s.status, StepStatus::Passed | StepStatus::Skipped)).map(|s| s.name.clone()).unwrap_or_default();
        if rep.exhausted {
            return Err(Stop::Attention(format!("Verification still fails after {} attempt(s) (first failing step: {first}). Nothing was pushed. Look at the worktree in the Director view; Resume gives the agent another round.", rep.attempt)));
        }
        round += 1;
        set(d, &rc.run_id, phase::IMPLEMENTING, &format!("Self-fix round {round} of {}: {first} failed", cfg.max_retries));
        let fix = prompt::fix_prompt(&format_for_agent(&rep), round);
        if prog.messages.is_empty() {
            prog.messages = vec![ChatMessage::system(prompt::system_prompt(&rc.wt.path, &rc.wt.branch)), ChatMessage::user(base_prompt.to_string())];
        }
        let mut msgs = std::mem::take(&mut prog.messages);
        msgs.push(ChatMessage::user(fix));
        let (m, text) = agent_round(d, rc, msgs, FIX_TURNS).await?;
        prog.messages = m;
        if !text.trim().is_empty() {
            prog.summary = text;
        }
    }
}

/// Commit whatever is uncommitted (through the approval path), then push. Both are idempotent.
async fn commit_and_push(d: &PipelineDeps, rc: &Rc, commit_msg: &str) -> Result<String, Stop> {
    let (dirty, _) = wt_state(rc.root(), rc.wt.base_sha.clone()).await?;
    if dirty > 0 {
        set(d, &rc.run_id, phase::COMMITTING, &format!("Committing {dirty} changed file(s)"));
        gated(d, rc, Arc::new(GitCommit), "git_commit", json!({ "message": commit_msg })).await?;
    }
    let (_, ahead_now) = wt_state(rc.root(), rc.wt.base_sha.clone()).await?;
    if ahead_now == 0 {
        return Err(Stop::Attention("The agent finished without changing anything, so there is nothing to push. Check the issue text and Resume, or close it.".into()));
    }
    set(d, &rc.run_id, phase::PUSHING, &format!("Pushing {}", rc.wt.branch));
    gated(d, rc, Arc::new(GitPush { conn: d.connectors.clone(), pusher: d.pusher.clone() }), TOOL_PUSH, json!({ "instance": rc.alias })).await?;
    let root = rc.root();
    let sha = blocking(move || git(&root, &["rev-parse", "HEAD"]).unwrap_or_default()).await?;
    patch(d, &rc.run_id, RunPatch { head_sha: Some(sha.clone()), ..Default::default() })?;
    Ok(sha)
}

// ------------------------------------------------------------------ the issue job

async fn load_ctx(d: &PipelineDeps, run: &IssueRunRow, wt: WorktreeRow) -> Result<Rc, Stop> {
    let ws = d.db.get_workspace(&run.workspace_id).map_err(fail)?.ok_or_else(|| Stop::Fail("the workspace no longer exists".into()))?;
    Ok(Rc { run_id: run.id.clone(), ws, wt, alias: run.instance_id.as_deref().and_then(|i| d.connectors.alias_of(i)) })
}

async fn issue_job(d: &Arc<PipelineDeps>, id: &str) -> Result<(), Stop> {
    let run = d.db.run_get(id).map_err(fail)?.ok_or_else(|| Stop::Fail("unknown run".into()))?;
    let ws = d.db.get_workspace(&run.workspace_id).map_err(fail)?.ok_or_else(|| Stop::Fail("the workspace no longer exists".into()))?;
    let alias = run.instance_id.as_deref().and_then(|i| d.connectors.alias_of(i));
    let n = run.issue_number as u64;
    let branch = branch_for(n);

    // 1. preparing: issue, existing PR, worktree, dependencies
    set(d, id, phase::PREPARING, "Reading the issue");
    let g = d.connectors.github_for(&ws.id, alias.as_deref()).await.map_err(fail)?;
    let issue = match g.api.get_issue(&g.repo, n).await {
        Ok(i) => i,
        Err(e) => {
            d.connectors.note_failure(&g.instance.id, &e);
            return Err(fail(e));
        }
    };
    if issue.summary.state != "open" {
        return Err(Stop::Fail(format!("issue #{n} is {}; Conduit only works on open issues", issue.summary.state)));
    }
    patch(d, id, RunPatch { title: Some(issue.summary.title.clone()), branch: Some(branch.clone()), instance_id: Some(g.instance.id.clone()), ..Default::default() })?;
    let _ = crate::index::issues::index_issue(&d.db, &ws.id, &g.instance.id, &issue);

    match g.api.find_pull_by_head(&g.repo, &branch).await {
        Ok(Some(p)) if p.state == "open" || p.merged => {
            note(d, id, &format!("a pull request for {branch} already exists (#{}); adopting it", p.number));
            return finish_with_pr(d, id, &ws, &g.api, &g.repo, &g.instance.id, p).await;
        }
        Ok(_) => {}
        Err(e) => return Err(fail(e)),
    }

    set(d, id, phase::PREPARING, "Preparing the worktree");
    let wt = ensure_worktree(d, &ws, &alias, n, id).await?;
    patch(d, id, RunPatch { worktree_id: Some(Some(wt.id.clone())), ..Default::default() })?;
    let rc = load_ctx(d, &run, wt).await?;
    install_deps(d, &rc).await;

    // 2. implementing (skipped when a previous attempt already left work behind)
    let (dirty, ahead) = wt_state(rc.root(), rc.wt.base_sha.clone()).await?;
    let hints = code_hints(d, &ws, &issue).await;
    let related = related_issues(d, &ws.id, n as i64, &issue.summary.title);
    let base_prompt = prompt::issue_prompt(&g.repo.slug(), &issue, &rc.wt.base_branch, &hints, &related);
    let mut prog = Progress::default();
    if dirty == 0 && ahead == 0 {
        set(d, id, phase::IMPLEMENTING, "The agent is working on the issue");
        let msgs = vec![ChatMessage::system(prompt::system_prompt(&rc.wt.path, &rc.wt.branch)), ChatMessage::user(base_prompt.clone())];
        let (m, text) = agent_round(d, &rc, msgs, IMPLEMENT_TURNS).await?;
        prog.messages = m;
        prog.summary = text;
    } else {
        note(d, id, &format!("resuming: the worktree already has {dirty} uncommitted file(s) and {ahead} commit(s); skipping the first agent pass"));
    }

    // 3. verification gate, 4. commit, 5. push
    verify_loop(d, &rc, &mut prog, &base_prompt).await?;
    commit_and_push(d, &rc, &prompt::commit_message(n, &issue.summary.title)).await?;

    // 6. draft pull request
    set(d, id, phase::OPENING_PR, "Opening the draft pull request");
    gated(
        d,
        &rc,
        Arc::new(GithubOpenPr { conn: d.connectors.clone(), db: d.db.clone() }),
        TOOL_OPEN_PR,
        json!({ "title": prompt::pr_title(n, &issue.summary.title), "body": prompt::pr_body(n, &prog.summary, &prog.verification), "instance": rc.alias }),
    )
    .await?;
    match g.api.find_pull_by_head(&g.repo, &branch).await {
        Ok(Some(p)) if p.state == "open" => finish_with_pr(d, id, &ws, &g.api, &g.repo, &g.instance.id, p).await,
        Ok(_) => Err(Stop::Fail("GitHub accepted the pull request but it cannot be found by its branch; open the repository's pull request list".into())),
        Err(e) => Err(fail(e)),
    }
}

async fn finish_with_pr(d: &PipelineDeps, id: &str, ws: &Workspace, api: &Arc<dyn GithubApi>, repo: &RepoRef, instance_id: &str, p: PullSummary) -> Result<(), Stop> {
    let ph = if p.merged { phase::MERGED } else { phase::DONE };
    patch(d, id, RunPatch { pr: Some((p.number as i64, p.url.clone())), head_sha: Some(p.head_sha.clone()), ..RunPatch::phase(ph, if p.merged { "The pull request was merged." } else { "Draft pull request opened. Review it in the PR card." }) })?;
    let _ = d.db.run_log(id, &format!("pull request #{} {}", p.number, p.url));
    if let Some(bus) = &d.cards {
        if let Ok(full) = api.get_pull(repo, p.number).await {
            let _ = drop_pr_card(d, bus, ws, instance_id, &repo.slug(), &full);
        }
    }
    Ok(())
}

/// Puts the pull request on the Workbench as a `github.pr` card (once per PR).
pub fn drop_pr_card(d: &PipelineDeps, bus: &CardBus, ws: &Workspace, instance_id: &str, repo: &str, p: &crate::connectors::github::PullDetail) -> Result<(), String> {
    const SESSION: &str = "workbench";
    let exists = d.db.list_cards(SESSION).map_err(|e| e.to_string())?.iter().any(|c| c.kind == "github.pr" && c.workspace_id.as_deref() == Some(&ws.id) && c.data["number"].as_u64() == Some(p.number));
    if exists {
        return Ok(());
    }
    let output = crate::agent::github_tools::pull_json(repo, p);
    let detail = json!({ "instanceId": instance_id });
    let tool = crate::agent::github_tools::GithubGetPr { conn: d.connectors.clone() };
    let draft = tool.card(&CardInput { name: "github_get_pr", args: &json!({ "number": p.number }), summary: "", detail: &detail, output: &output, ok: true });
    let mut data = draft.data.clone();
    data["args"] = json!({ "number": p.number });
    let now = crate::db::now_secs();
    let card = Card {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: SESSION.to_string(),
        workspace_id: Some(ws.id.clone()),
        kind: draft.kind,
        title: draft.title,
        status: CardStatus::Ready,
        stale: false,
        rev: 1,
        compact: false,
        origin: CardOrigin::User,
        call_id: None,
        run_id: None,
        instance_id: draft.instance_id,
        data,
        exports: draft.exports,
        created_at: now,
        updated_at: now,
    };
    bus.add_card(&card, "create").map_err(|e| e.to_string())
}

async fn ensure_worktree(d: &PipelineDeps, ws: &Workspace, alias: &Option<String>, issue: u64, run_id: &str) -> Result<WorktreeRow, Stop> {
    let repo = PathBuf::from(&ws.root_path);
    let (r2, fallback) = (repo.clone(), ws.default_branch.clone());
    let default = blocking(move || detect_default_branch(&r2).unwrap_or(fallback)).await?;
    // Start from what is on GitHub, not from a local branch that may be days behind. Best effort.
    let base = match d.pusher.fetch_base(&repo, &ws.id, alias.as_deref(), &default).await {
        Ok(r) => r,
        Err(e) => {
            note(d, run_id, &format!("could not refresh {default} from GitHub ({e}); using the local branch"));
            default
        }
    };
    let (db, wsid) = (d.db.clone(), ws.id.clone());
    blocking(move || -> Result<WorktreeRow, String> {
        let created = create_worktree(&repo, issue, &base).map_err(|e| e.to_string())?;
        db.upsert_worktree(&wsid, issue as i64, &created.branch, &created.path, &created.base_branch, &created.base_sha).map_err(|e| e.to_string())
    })
    .await?
    .map_err(Stop::Fail)
}

/// A fresh worktree has no `node_modules`; `pnpm typecheck` would fail for a reason unrelated to the change.
async fn install_deps(d: &PipelineDeps, rc: &Rc) {
    let root = rc.root();
    if !root.join("package.json").is_file() || root.join("node_modules").is_dir() || !root.join("pnpm-lock.yaml").is_file() {
        return;
    }
    set(d, &rc.run_id, phase::PREPARING, "Installing dependencies (pnpm install --frozen-lockfile)");
    let _ = d.db.audit(Some(&rc.ws.id), "pipeline", &format!("pnpm install --frozen-lockfile in {}", rc.wt.path), "ALLOWED");
    let mut spec = RunSpec::new("pnpm install --frozen-lockfile", ["pnpm", "install", "--frozen-lockfile"].iter().map(|s| s.to_string()).collect(), root);
    spec.timeout = std::time::Duration::from_secs(1800);
    let r = d.exec.run(&uuid::Uuid::new_v4().to_string(), spec, None).await;
    if !r.success() {
        note(d, &rc.run_id, &format!("dependency install did not succeed ({}); verification will say what is missing", r.error.unwrap_or_else(|| format!("exit {:?}", r.exit_code))));
    }
}

async fn code_hints(d: &PipelineDeps, ws: &Workspace, issue: &crate::connectors::github::IssueDetail) -> Vec<String> {
    let terms = prompt::search_terms(&issue.summary.title, &issue.body, 4);
    let (index, ws) = (d.index.clone(), ws.clone());
    blocking(move || {
        let Some(target) = crate::index::Target::main(&ws) else { return vec![] };
        let mut out: Vec<String> = vec![];
        for t in terms {
            if let Ok(res) = index.search(&target, &t, &crate::index::search::SearchOptions { limit: 3, ..Default::default() }) {
                for h in res.hits {
                    let line = format!("{}:{}-{}{}", h.path, h.start_line, h.end_line, if h.symbol.is_empty() { String::new() } else { format!("  {}", h.symbol) });
                    if !out.contains(&line) && out.len() < 10 {
                        out.push(line);
                    }
                }
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

fn related_issues(d: &PipelineDeps, ws_id: &str, own: i64, title: &str) -> Vec<String> {
    crate::index::issues::search(&d.db, ws_id, title, 5, Some("open"), crate::db::now_secs())
        .map(|hits| hits.into_iter().filter(|h| h.number != own).take(4).map(|h| format!("#{} {}", h.number, h.title)).collect())
        .unwrap_or_default()
}

// ------------------------------------------------------------------ the review job

async fn review_job(d: &Arc<PipelineDeps>, id: &str, pr: u64) -> Result<(), Stop> {
    let run = d.db.run_get(id).map_err(fail)?.ok_or_else(|| Stop::Fail("unknown run".into()))?;
    let wt = run.worktree_id.as_deref().and_then(|w| d.db.get_worktree_row(w).ok().flatten()).filter(|w| Path::new(&w.path).is_dir()).ok_or_else(|| Stop::Fail("the worktree is gone".into()))?;
    let rc = load_ctx(d, &run, wt).await?;

    set(d, id, phase::ADDRESSING, "Reading the review");
    let g = d.connectors.github_for(&rc.ws.id, rc.alias.as_deref()).await.map_err(fail)?;
    let p = match g.api.get_pull(&g.repo, pr).await {
        Ok(p) => p,
        Err(e) => {
            d.connectors.note_failure(&g.instance.id, &e);
            return Err(fail(e));
        }
    };
    if p.merged || p.state != "open" {
        return Err(Stop::Fail(format!("pull request #{pr} is {}", if p.merged { "merged" } else { "closed" })));
    }
    if p.review_comments.is_empty() && !p.reviews.iter().any(|r| r.state == "CHANGES_REQUESTED" && !r.body.trim().is_empty()) {
        return Err(Stop::Attention("There are no inline comments and no change request to address on this pull request.".into()));
    }
    // The branch on GitHub must be something this worktree contains; otherwise a push would be rejected (or worse, lose work).
    let (root, sha) = (rc.root(), p.head_sha.clone());
    let contains = blocking(move || git_probe(&root, &["merge-base", "--is-ancestor", &sha, "HEAD"]).unwrap_or(false)).await?;
    if !contains {
        return Err(Stop::Attention(format!("The pull request branch on GitHub ({}) has commits that this worktree does not have. Conduit never force-pushes: pull them into the worktree yourself, then try again.", p.head_sha.chars().take(8).collect::<String>())));
    }

    set(d, id, phase::ADDRESSING, "The agent is addressing the review comments");
    let base_prompt = prompt::review_prompt(pr, &p.title, &p.reviews, &p.review_comments);
    let msgs = vec![ChatMessage::system(prompt::system_prompt(&rc.wt.path, &rc.wt.branch)), ChatMessage::user(base_prompt.clone())];
    let (m, text) = agent_round(d, &rc, msgs, FIX_TURNS).await?;
    let mut prog = Progress { messages: m, summary: text, verification: vec![] };
    verify_loop(d, &rc, &mut prog, &base_prompt).await?;
    commit_and_push(d, &rc, &format!("Address review feedback on #{pr}")).await?;
    let rounds = run.rounds + 1;
    patch(d, id, RunPatch { rounds: Some(rounds), ..RunPatch::phase(phase::DONE, &format!("Pushed fixes for review round {rounds}. The pull request updates itself; reload its card.")) })?;
    Ok(())
}
