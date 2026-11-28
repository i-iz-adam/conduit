//! File watching, split so the interesting logic is testable without a real watcher:
//!  * `Coalescer` (pure, explicit `Instant`s): debounces bursts, keeps the final state per path
//!    (an editor's save-via-rename is one change), and degrades to "rescan" on storms and overflow.
//!  * `FsWatcher` trait + `NotifyWatcher` (the `notify` crate: inotify / FSEvents / ReadDirectoryChangesW).
//!  * `run_loop`: the driver (events in, batches out, retries for locked files).
//! Events for ignored paths (target/, node_modules/, .git/, gitignored, secrets) are dropped before they reach
//! the coalescer and never extend the debounce window, so `cargo build` cannot starve real edits.

use super::rules::Rules;
use crate::exec::stack::is_manifest_name;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawKind {
    Create,
    Modify,
    Remove,
    RenameFrom,
    RenameTo,
}

#[derive(Debug, Clone)]
pub enum WatchMsg {
    Event { kind: RawKind, path: PathBuf },
    /// Kernel queue overflow / "rescan needed" flag.
    Overflow,
    Error(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    pub changed: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    pub rescan: bool,
    pub manifest_touched: bool,
    pub ignore_files_touched: bool,
    pub events: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct CoalesceConfig {
    pub quiet: Duration,
    pub max_wait: Duration,
    pub max_paths: usize,
}

impl Default for CoalesceConfig {
    fn default() -> Self {
        Self { quiet: Duration::from_millis(300), max_wait: Duration::from_secs(2), max_paths: 2000 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fin {
    Present,
    Absent,
}

pub struct Coalescer {
    cfg: CoalesceConfig,
    state: BTreeMap<String, Fin>,
    first: Option<Instant>,
    last: Option<Instant>,
    rescan: bool,
    manifest: bool,
    ignore_files: bool,
    events: usize,
}

impl Coalescer {
    pub fn new(cfg: CoalesceConfig) -> Self {
        Self { cfg, state: BTreeMap::new(), first: None, last: None, rescan: false, manifest: false, ignore_files: false, events: 0 }
    }

    fn touch(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
        self.events += 1;
    }

    /// `rel` is root-relative with `/`, already accepted by the path filter.
    pub fn push(&mut self, rel: &str, kind: &RawKind, now: Instant) {
        self.touch(now);
        let name = rel.rsplit('/').next().unwrap_or(rel);
        if is_manifest_name(name) {
            self.manifest = true;
        }
        if name == ".gitignore" || name == ".conduitignore" {
            self.ignore_files = true;
        }
        if self.rescan {
            return;
        }
        let fin = match kind {
            RawKind::Create | RawKind::Modify | RawKind::RenameTo => Fin::Present,
            RawKind::Remove | RawKind::RenameFrom => Fin::Absent,
        };
        self.state.insert(rel.to_string(), fin);
        if self.state.len() > self.cfg.max_paths {
            // Storm (git checkout, branch switch): stop tracking paths, rescan instead.
            self.rescan = true;
            self.state.clear();
        }
    }

    pub fn push_rescan(&mut self, now: Instant) {
        self.touch(now);
        self.rescan = true;
        self.state.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.first.is_none()
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        Some((last + self.cfg.quiet).min(first + self.cfg.max_wait))
    }

    pub fn poll(&mut self, now: Instant) -> Option<Batch> {
        let deadline = self.next_deadline()?;
        if now < deadline {
            return None;
        }
        let mut b = Batch { rescan: self.rescan, manifest_touched: self.manifest, ignore_files_touched: self.ignore_files, events: self.events, ..Default::default() };
        for (p, f) in std::mem::take(&mut self.state) {
            match f {
                Fin::Present => b.changed.insert(p),
                Fin::Absent => b.removed.insert(p),
            };
        }
        self.first = None;
        self.last = None;
        self.rescan = false;
        self.manifest = false;
        self.ignore_files = false;
        self.events = 0;
        Some(b)
    }
}

pub trait FsWatcher: Send {
    fn start(&mut self, root: &Path, tx: Sender<WatchMsg>) -> Result<(), String>;
    fn stop(&mut self);
}

pub struct NotifyWatcher {
    inner: Option<notify::RecommendedWatcher>,
}

impl NotifyWatcher {
    pub fn new() -> Self {
        Self { inner: None }
    }
}

impl Default for NotifyWatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// Maps one `notify` event to messages. Windows delivers renames as separate From/To events; inotify/FSEvents
/// may deliver `Both` with two paths. Access events (notify 8 reports opens) are ignored.
pub fn convert_event(ev: notify::Event) -> Vec<WatchMsg> {
    use notify::event::{ModifyKind, RenameMode};
    use notify::EventKind;
    if ev.need_rescan() {
        return vec![WatchMsg::Overflow];
    }
    let mk = |kind: RawKind, p: &PathBuf| WatchMsg::Event { kind, path: p.clone() };
    match ev.kind {
        EventKind::Access(_) => vec![],
        EventKind::Create(_) => ev.paths.iter().map(|p| mk(RawKind::Create, p)).collect(),
        EventKind::Remove(_) => ev.paths.iter().map(|p| mk(RawKind::Remove, p)).collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => ev.paths.iter().map(|p| mk(RawKind::RenameFrom, p)).collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => ev.paths.iter().map(|p| mk(RawKind::RenameTo, p)).collect(),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if ev.paths.len() >= 2 => vec![mk(RawKind::RenameFrom, &ev.paths[0]), mk(RawKind::RenameTo, &ev.paths[1])],
        EventKind::Modify(_) | EventKind::Any | EventKind::Other => ev.paths.iter().map(|p| mk(RawKind::Modify, p)).collect(),
    }
}

impl FsWatcher for NotifyWatcher {
    fn start(&mut self, root: &Path, tx: Sender<WatchMsg>) -> Result<(), String> {
        use notify::{RecursiveMode, Watcher};
        let handler = move |res: notify::Result<notify::Event>| match res {
            Ok(ev) => {
                for m in convert_event(ev) {
                    let _ = tx.send(m);
                }
            }
            Err(e) => {
                let _ = tx.send(WatchMsg::Error(e.to_string()));
            }
        };
        let mut w = notify::recommended_watcher(handler).map_err(|e| e.to_string())?;
        w.watch(root, RecursiveMode::Recursive).map_err(|e| e.to_string())?;
        self.inner = Some(w);
        Ok(())
    }

    fn stop(&mut self) {
        self.inner = None; // dropping the watcher unregisters it
    }
}

/// Maps absolute event paths to accepted root-relative paths.
pub struct PathFilter {
    pub rules: Rules,
}

impl PathFilter {
    /// None = ignore this event. Directories cannot be stat'ed after a removal, so "is a dir" is a best guess
    /// from the filesystem; both interpretations pass the name rules.
    pub fn accept(&self, abs: &Path) -> Option<String> {
        let rel = self.rules.rel_of(abs)?;
        if rel.is_empty() {
            return None;
        }
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        // Ignore-file edits and manifests must always get through (they change the rules / the stack).
        if name == ".gitignore" || name == ".conduitignore" || is_manifest_name(name) {
            return if self.rules.skip_path(&rel, false).is_some() { None } else { Some(rel) };
        }
        let is_dir = abs.is_dir();
        if self.rules.check(abs, is_dir).is_some() {
            return None;
        }
        Some(rel)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopEvent {
    Batch(Batch),
    WatcherError(String),
    Stopped,
}

/// Drives a coalescer from a message channel until `stop` is set or the channel closes. Locked files
/// reported by `on_batch` are re-queued with exponential backoff (1s, 2s, 4s, ... up to 5 tries).
pub fn run_loop(
    rx: Receiver<WatchMsg>,
    filter: &PathFilter,
    cfg: CoalesceConfig,
    stop: &AtomicBool,
    on_event: &mut dyn FnMut(LoopEvent) -> Vec<String>,
) {
    let mut co = Coalescer::new(cfg);
    let mut retry: Vec<(Instant, String, u32)> = vec![];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let now = Instant::now();
        let mut wait = Duration::from_millis(250);
        if let Some(d) = co.next_deadline() {
            wait = wait.min(d.saturating_duration_since(now));
        }
        if let Some(r) = retry.iter().map(|r| r.0).min() {
            wait = wait.min(r.saturating_duration_since(now));
        }
        match rx.recv_timeout(wait.max(Duration::from_millis(5))) {
            Ok(WatchMsg::Event { kind, path }) => {
                if let Some(rel) = filter.accept(&path) {
                    co.push(&rel, &kind, Instant::now());
                }
            }
            Ok(WatchMsg::Overflow) => co.push_rescan(Instant::now()),
            Ok(WatchMsg::Error(e)) => {
                on_event(LoopEvent::WatcherError(e));
                co.push_rescan(Instant::now());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = Instant::now();
        let mut due = vec![];
        retry.retain(|(t, rel, n)| if *t <= now { due.push((rel.clone(), *n)); false } else { true });
        for (rel, _) in &due {
            co.push(rel, &RawKind::Modify, now);
        }
        if let Some(batch) = co.poll(now) {
            let locked = on_event(LoopEvent::Batch(batch));
            for rel in locked {
                let tries = due.iter().find(|(r, _)| *r == rel).map(|(_, n)| n + 1).unwrap_or(1);
                if tries <= 5 {
                    retry.push((Instant::now() + Duration::from_secs(1u64 << (tries - 1).min(4)), rel, tries));
                }
            }
        }
    }
    on_event(LoopEvent::Stopped);
}
