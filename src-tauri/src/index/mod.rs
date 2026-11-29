//! Slice 4: the code indexer. See `docs/SLICE4_NOTES.md` for the design decisions.
//!
//! `IndexService` owns scans (background threads, cancellable), watchers (one per active scope) and the status
//! shown in the Memory view. Scope keys: the main tree is indexed under the workspace id, a git worktree under
//! `wt:<worktree id>`, as an independent index with its own watcher, so an agent working in a worktree always
//! searches its own files (and its own edits), never stale main-tree content.

pub mod chunk;
pub mod indexer;
pub mod issues;
pub mod redact;
pub mod rules;
pub mod search;
pub mod watch;

#[cfg(test)]
mod tests;

use crate::db::{Database, IndexTotals, WorktreeRow, Workspace};
use crate::events::EventSink;
use crate::exec::stack::{detect_stack, StackInfo};
use indexer::{Indexer, IndexerFs, Progress, RealFs, RunStats};
use rules::Rules;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use watch::{run_loop, CoalesceConfig, FsWatcher, LoopEvent, NotifyWatcher, PathFilter};

/// How long a worktree/main search may reuse a recent sync before stat-walking again.
const FRESH_FOR: Duration = Duration::from_millis(1500);

pub fn worktree_scope(worktree_id: &str) -> String {
    format!("wt:{worktree_id}")
}

#[derive(Debug, Clone)]
pub struct Target {
    pub workspace_id: String,
    pub scope: String,
    pub root: PathBuf,
    pub label: String,
}

impl Target {
    pub fn main(ws: &Workspace) -> Option<Target> {
        let root = crate::scope::Scope::new(Path::new(&ws.root_path)).ok()?.root().to_path_buf();
        Some(Target { workspace_id: ws.id.clone(), scope: ws.id.clone(), root, label: "main tree".into() })
    }

    pub fn worktree(workspace_id: &str, wt: &WorktreeRow) -> Option<Target> {
        let root = crate::scope::Scope::new(Path::new(&wt.path)).ok()?.root().to_path_buf();
        Some(Target { workspace_id: workspace_id.into(), scope: worktree_scope(&wt.id), root, label: format!("worktree {}", wt.branch) })
    }

    pub fn is_main(&self) -> bool {
        self.scope == self.workspace_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    Sync,
    Rebuild,
}

struct Job {
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<Option<Progress>>>,
    mode: ScanMode,
}

struct WatchHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    workspace_id: String,
    state: Arc<Mutex<(String, String)>>,
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, Job>,
    watchers: HashMap<String, WatchHandle>,
    last_sync: HashMap<String, Instant>,
}

struct Shared {
    db: Arc<Database>,
    events: Arc<dyn EventSink>,
    fs: Arc<dyn IndexerFs>,
    coalesce: CoalesceConfig,
}

type WatcherFactory = Box<dyn Fn() -> Box<dyn FsWatcher> + Send + Sync>;

pub struct IndexService {
    shared: Arc<Shared>,
    state: Arc<Mutex<State>>,
    factory: WatcherFactory,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobStatus {
    pub mode: ScanMode,
    pub phase: String,
    pub done: usize,
    pub total: usize,
    pub current: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub finished_at: i64,
    pub duration_ms: i64,
    pub status: String,
    pub message: String,
    pub stats: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatcherStatus {
    pub state: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoreSettings {
    pub exclude: Vec<String>,
    pub include: Vec<String>,
    pub builtin: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub scope: String,
    pub workspace_id: String,
    pub label: String,
    pub root: String,
    pub totals: IndexTotals,
    pub last_run: Option<LastRun>,
    pub job: Option<JobStatus>,
    pub watcher: WatcherStatus,
    pub needs_rebuild: bool,
    pub stack: StackInfo,
    pub ignores: IgnoreSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// Still building after the wait budget; results may be incomplete.
    Building { done: usize, total: usize },
}

fn has_project_marker(root: &Path) -> bool {
    [".git", "Cargo.toml", "package.json", "pyproject.toml", "go.mod"].iter().any(|m| root.join(m).exists())
}

impl Shared {
    fn rules(&self, t: &Target) -> Rules {
        let (exclude, include) = self.db.workspace_ignore_overrides(&t.workspace_id).unwrap_or_default();
        Rules::new(&t.root, &exclude, &include)
    }

    fn refresh_stack(&self, t: &Target, rules: &Rules) {
        if !t.is_main() {
            return;
        }
        let info = detect_stack(&t.root, &|rel| rules.prune_dir(rel));
        let json = info.to_json();
        if self.db.workspace_stack_json(&t.workspace_id).ok().as_deref() != Some(json.as_str()) {
            let _ = self.db.set_workspace_stack_json(&t.workspace_id, &json);
            self.events.emit("index:stack", json!({ "workspaceId": t.workspace_id, "stack": info }));
        }
    }

    fn run_scan(&self, t: &Target, mode: ScanMode, cancel: &AtomicBool, slot: &Mutex<Option<Progress>>) -> RunStats {
        let rules = self.rules(t);
        if mode == ScanMode::Rebuild {
            let _ = self.db.index_purge_scope(&t.scope);
        }
        self.refresh_stack(t, &rules);
        let ix = Indexer { db: &self.db, fs: self.fs.as_ref(), rules: &rules, scope: &t.scope, workspace_id: &t.workspace_id };
        let events = &self.events;
        let scope = t.scope.clone();
        let mut stats = ix.scan(cancel, &mut |p: Progress| {
            events.emit("index:progress", json!({ "scope": scope, "phase": p.phase, "done": p.done, "total": p.total, "current": p.current }));
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
        });
        stats.cancelled = stats.cancelled || cancel.load(Ordering::Relaxed);
        let status = if stats.cancelled { "cancelled" } else { "done" };
        let msg = if stats.truncated { format!("stopped at {} files; add ignore patterns to index the rest", rules::MAX_FILES) } else { String::new() };
        let _ = self.db.index_record_run(&t.scope, &t.workspace_id, stats.duration_ms as i64, status, &serde_json::to_string(&stats).unwrap_or_default(), &msg);
        if !stats.cancelled && t.is_main() {
            let _ = self.db.kv_set("index.needs_rebuild", "0");
        }
        self.events.emit("index:done", json!({ "scope": t.scope, "status": status, "stats": stats, "message": msg }));
        stats
    }
}

impl IndexService {
    pub fn new(db: Arc<Database>, events: Arc<dyn EventSink>) -> Self {
        Self {
            shared: Arc::new(Shared { db, events, fs: Arc::new(RealFs), coalesce: CoalesceConfig::default() }),
            state: Arc::new(Mutex::new(State::default())),
            factory: Box::new(|| Box::new(NotifyWatcher::new())),
        }
    }

    pub fn with_fs(mut self, fs: Arc<dyn IndexerFs>) -> Self {
        let s = &self.shared;
        self.shared = Arc::new(Shared { db: s.db.clone(), events: s.events.clone(), fs, coalesce: s.coalesce });
        self
    }

    pub fn with_coalesce(mut self, cfg: CoalesceConfig) -> Self {
        let s = &self.shared;
        self.shared = Arc::new(Shared { db: s.db.clone(), events: s.events.clone(), fs: s.fs.clone(), coalesce: cfg });
        self
    }

    pub fn with_watcher_factory(mut self, f: WatcherFactory) -> Self {
        self.factory = f;
        self
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------------------------------------------------------------- scans

    /// Runs a scan synchronously on the calling thread (tests, tools that must wait).
    pub fn scan_blocking(&self, t: &Target, mode: ScanMode) -> RunStats {
        let cancel = AtomicBool::new(false);
        let slot = Mutex::new(None);
        let s = self.shared.run_scan(t, mode, &cancel, &slot);
        self.st().last_sync.insert(t.scope.clone(), Instant::now());
        s
    }

    /// Starts a background scan. Ok(false) when one is already running for the scope.
    pub fn start_scan(&self, t: &Target, mode: ScanMode) -> bool {
        let job = Job { cancel: Arc::new(AtomicBool::new(false)), progress: Arc::new(Mutex::new(None)), mode };
        let (cancel, slot) = (job.cancel.clone(), job.progress.clone());
        {
            let mut st = self.st();
            if st.jobs.contains_key(&t.scope) {
                return false;
            }
            st.jobs.insert(t.scope.clone(), job);
        }
        let scope_key = t.scope.clone();
        let (shared, state, t) = (self.shared.clone(), self.state.clone(), t.clone());
        std::thread::Builder::new()
            .name(format!("index-scan-{}", t.scope))
            .spawn(move || {
                shared.run_scan(&t, mode, &cancel, &slot);
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.jobs.remove(&t.scope);
                st.last_sync.insert(t.scope.clone(), Instant::now());
            })
            .map(|_| true)
            .unwrap_or_else(|_| {
                self.st().jobs.remove(&scope_key);
                false
            })
    }

    pub fn cancel(&self, scope: &str) -> bool {
        match self.st().jobs.get(scope) {
            Some(j) => {
                j.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    pub fn is_running(&self, scope: &str) -> bool {
        self.st().jobs.contains_key(scope)
    }

    pub fn wait_idle(&self, scope: &str, budget: Duration) -> bool {
        let end = Instant::now() + budget;
        while self.is_running(scope) {
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }

    /// Makes the scope current before a search: first use builds the index, later uses run a quick stat-based sync
    /// (unchanged files are not read), so an agent that just edited a file sees that edit even if the watcher's
    /// debounce has not fired yet. Waits at most `wait`.
    pub fn ensure_ready(&self, t: &Target, wait: Duration) -> Readiness {
        let never = self.shared.db.index_last_run(&t.scope).ok().flatten().is_none();
        let fresh = self.st().last_sync.get(&t.scope).map(|i| i.elapsed() < FRESH_FOR).unwrap_or(false);
        if never || !fresh {
            self.start_scan(t, ScanMode::Sync);
        }
        if self.wait_idle(&t.scope, wait) {
            Readiness::Ready
        } else {
            let p = self.st().jobs.get(&t.scope).and_then(|j| j.progress.lock().ok().and_then(|g| g.clone()));
            Readiness::Building { done: p.as_ref().map(|p| p.done).unwrap_or(0), total: p.map(|p| p.total).unwrap_or(0) }
        }
    }

    pub fn remove_scope(&self, scope: &str) {
        self.unwatch(scope);
        self.cancel(scope);
        self.wait_idle(scope, Duration::from_secs(5));
        let _ = self.shared.db.index_purge_scope(scope);
    }

    // ---------------------------------------------------------------- watching

    pub fn watcher_state(&self, scope: &str) -> WatcherStatus {
        match self.st().watchers.get(scope) {
            Some(w) => {
                let g = w.state.lock().unwrap_or_else(|e| e.into_inner());
                WatcherStatus { state: g.0.clone(), message: g.1.clone() }
            }
            None => WatcherStatus { state: "stopped".into(), message: String::new() },
        }
    }

    pub fn watch(&self, t: &Target) -> Result<(), String> {
        if self.st().watchers.contains_key(&t.scope) {
            return Ok(());
        }
        let rules = self.shared.rules(t);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = (self.factory)();
        // Watch the `\\?\`-stripped path: notify's Windows backend and the OS agree on that form.
        let watch_root = PathBuf::from(crate::scope::display_path(&t.root));
        watcher.start(&watch_root, tx).map_err(|e| {
            self.shared.events.emit("index:watcher", json!({ "scope": t.scope, "state": "error", "message": e }));
            e
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(("watching".to_string(), String::new())));
        let (shared, stop2, state2, t2) = (self.shared.clone(), stop.clone(), state.clone(), t.clone());
        let join = std::thread::Builder::new()
            .name(format!("index-watch-{}", t.scope))
            .spawn(move || {
                let _keep_alive = watcher; // dropped (unregistered) when the loop ends
                let filter = PathFilter { rules: rules.clone() };
                let set = |s: &str, m: &str| {
                    *state2.lock().unwrap_or_else(|e| e.into_inner()) = (s.to_string(), m.to_string());
                    shared.events.emit("index:watcher", json!({ "scope": t2.scope, "state": s, "message": m }));
                };
                set("watching", "");
                run_loop(rx, &filter, shared.coalesce, &stop2, &mut |ev| match ev {
                    LoopEvent::Batch(batch) => {
                        let ix = Indexer { db: &shared.db, fs: shared.fs.as_ref(), rules: &rules, scope: &t2.scope, workspace_id: &t2.workspace_id };
                        if batch.rescan {
                            set("rescanning", "");
                        }
                        let res = ix.apply_batch(&batch, &stop2);
                        if batch.manifest_touched || batch.ignore_files_touched {
                            shared.refresh_stack(&t2, &rules);
                        }
                        let _ = shared.db.index_record_run(&t2.scope, &t2.workspace_id, res.stats.duration_ms as i64, "done", &serde_json::to_string(&res.stats).unwrap_or_default(), "");
                        shared.events.emit("index:changed", json!({ "scope": t2.scope, "stats": res.stats, "rescanned": res.rescanned, "renames": res.renames }));
                        if batch.rescan {
                            set("watching", "");
                        }
                        res.locked
                    }
                    LoopEvent::WatcherError(e) => {
                        set("error", &e);
                        vec![]
                    }
                    LoopEvent::Stopped => {
                        set("stopped", "");
                        vec![]
                    }
                });
            })
            .map_err(|e| e.to_string())?;
        self.st().watchers.insert(t.scope.clone(), WatchHandle { stop, join: Some(join), workspace_id: t.workspace_id.clone(), state });
        Ok(())
    }

    pub fn unwatch(&self, scope: &str) {
        let h = self.st().watchers.remove(scope);
        if let Some(mut h) = h {
            h.stop.store(true, Ordering::Relaxed);
            if let Some(j) = h.join.take() {
                let _ = j.join();
            }
        }
    }

    /// Stops every watcher that does not belong to `keep` (workspace switch).
    pub fn unwatch_other_workspaces(&self, keep: &str) {
        let scopes: Vec<String> = self.st().watchers.iter().filter(|(_, w)| w.workspace_id != keep).map(|(s, _)| s.clone()).collect();
        for s in scopes {
            self.unwatch(&s);
        }
    }

    pub fn stop_all(&self) {
        let scopes: Vec<String> = self.st().watchers.keys().cloned().collect();
        for s in scopes {
            self.unwatch(&s);
        }
    }

    /// Switches indexing to this workspace (and its active worktree): stops other watchers, starts watchers,
    /// and kicks off a background sync when a scope was never indexed or was flagged for rebuild.
    /// Folders that look like nothing (no `.git`, no manifest) are not auto-indexed; use Re-Index.
    pub fn activate(&self, ws: &Workspace, worktree: Option<&WorktreeRow>) {
        self.unwatch_other_workspaces(&ws.id);
        let mut targets: Vec<Target> = Target::main(ws).into_iter().collect();
        if let Some(wt) = worktree {
            targets.extend(Target::worktree(&ws.id, wt));
        } else {
            // A previously active worktree's watcher is no longer needed.
            let stale: Vec<String> = self.st().watchers.keys().filter(|s| s.starts_with("wt:")).cloned().collect();
            stale.into_iter().for_each(|s| self.unwatch(&s));
        }
        let flagged = self.shared.db.kv_get("index.needs_rebuild").ok().flatten().as_deref() == Some("1");
        for t in targets {
            if !has_project_marker(&t.root) {
                continue;
            }
            let never = self.shared.db.index_last_run(&t.scope).ok().flatten().is_none();
            let _ = self.watch(&t);
            if never || (flagged && t.is_main()) {
                self.start_scan(&t, if flagged && t.is_main() { ScanMode::Rebuild } else { ScanMode::Sync });
            } else {
                self.start_scan(&t, ScanMode::Sync); // cheap: stat-compares every file, reads only what changed
            }
        }
    }

    // ---------------------------------------------------------------- status

    pub fn status(&self, t: &Target) -> IndexStatus {
        let db = &self.shared.db;
        let (exclude, include) = db.workspace_ignore_overrides(&t.workspace_id).unwrap_or_default();
        let last_run = db.index_last_run(&t.scope).ok().flatten().map(|r| LastRun {
            finished_at: r.finished_at,
            duration_ms: r.duration_ms,
            status: r.status,
            message: r.message,
            stats: serde_json::from_str(&r.stats_json).unwrap_or(serde_json::Value::Null),
        });
        let job = self.st().jobs.get(&t.scope).map(|j| {
            let p = j.progress.lock().ok().and_then(|g| g.clone());
            JobStatus {
                mode: j.mode,
                phase: p.as_ref().map(|p| p.phase.to_string()).unwrap_or_else(|| "scan".into()),
                done: p.as_ref().map(|p| p.done).unwrap_or(0),
                total: p.as_ref().map(|p| p.total).unwrap_or(0),
                current: p.map(|p| p.current).unwrap_or_default(),
            }
        });
        IndexStatus {
            scope: t.scope.clone(),
            workspace_id: t.workspace_id.clone(),
            label: t.label.clone(),
            root: crate::scope::display_path(&t.root),
            totals: db.index_totals(&t.scope, &t.workspace_id).unwrap_or_default(),
            last_run,
            job,
            watcher: self.watcher_state(&t.scope),
            needs_rebuild: db.kv_get("index.needs_rebuild").ok().flatten().as_deref() == Some("1") && t.is_main(),
            stack: StackInfo::from_json(&db.workspace_stack_json(&t.workspace_id).unwrap_or_default()),
            ignores: IgnoreSettings { exclude, include, builtin: rules::BUILTIN_SKIP_DIRS.iter().map(|s| s.to_string()).collect() },
        }
    }

    pub fn db(&self) -> &Arc<Database> {
        &self.shared.db
    }

    pub fn search(&self, t: &Target, query: &str, opts: &search::SearchOptions) -> crate::db::DbResult<search::SearchResult> {
        let now_ms = crate::db::now_secs() * 1000;
        search::search(&self.shared.db, &t.workspace_id, &t.scope, query, opts, now_ms)
    }
}

impl Drop for IndexService {
    fn drop(&mut self) {
        self.stop_all();
    }
}
