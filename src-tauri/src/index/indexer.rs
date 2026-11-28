//! Walks a tree and keeps the FTS5 tables in step with it, incrementally and idempotently.
//!
//! * `prepare_file` is the single decision point for one file (skip rules, stat fast path, blake3, decode,
//!   redact, chunk); it never writes. Scans batch its results into transactions; the watcher and the agent
//!   tools apply single files through the same function, so every path produces identical rows.
//! * A file is unchanged when size and mtime match the stored row (no read at all) or, after a read, when the
//!   blake3 hash matches (only the mtime is refreshed).
//! * Rebuild = purge the scope, then scan. Sync = scan only: new and changed files are indexed, files that
//!   vanished or became ignored are removed.

use super::chunk::{chunk_code, chunk_doc, doc_title, language_for, FileKind};
use super::redact::redact;
use super::rules::{is_reparse_point, looks_binary, looks_generated, looks_minified, Rules, SkipReason, MAX_FILES, MAX_FILE_BYTES};
use super::watch::Batch;
use crate::db::{Database, FileMeta, FileRow, IndexOp, StoredChunk};
use crate::scope::Scope;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, UNIX_EPOCH};

const BATCH_OPS: usize = 64;
/// A watcher batch bigger than this (git checkout, branch switch) is handled as an incremental rescan.
pub const RESCAN_THRESHOLD: usize = 400;

/// File access behind a trait so lock/permission failures can be tested on any OS.
pub trait IndexerFs: Send + Sync {
    fn metadata(&self, p: &Path) -> io::Result<std::fs::Metadata> {
        std::fs::symlink_metadata(p)
    }
    fn read(&self, p: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(p)
    }
}

pub struct RealFs;
impl IndexerFs for RealFs {}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RunStats {
    pub files_seen: usize,
    pub files_indexed: usize,
    pub files_unchanged: usize,
    pub files_touched: usize,
    pub files_removed: usize,
    pub chunks_written: usize,
    pub bytes_read: u64,
    pub locked: usize,
    pub skipped: BTreeMap<String, usize>,
    pub duration_ms: u64,
    pub cancelled: bool,
    pub truncated: bool,
}

impl RunStats {
    fn skip(&mut self, r: SkipReason) {
        *self.skipped.entry(r.label().to_string()).or_default() += 1;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOutcome {
    Indexed { chunks: usize, hash: String },
    Unchanged,
    Touched,
    Skipped(SkipReason),
    Removed,
    Locked,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
    pub current: String,
}

#[derive(Debug, Default)]
pub struct ApplyResult {
    pub stats: RunStats,
    pub locked: Vec<String>,
    pub renames: usize,
    pub rescanned: bool,
}

pub struct Indexer<'a> {
    pub db: &'a Database,
    pub fs: &'a dyn IndexerFs,
    pub rules: &'a Rules,
    pub scope: &'a str,
    pub workspace_id: &'a str,
}

fn mtime_ms(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Windows reports a file another process holds open without sharing as os error 32 (sharing violation) or 33
/// (lock violation); both are transient.
pub fn is_locked_error(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(32) | Some(33))
}

/// UTF-8 (BOM stripped), UTF-16 LE/BE with BOM (what PowerShell `>` writes), otherwise lossy UTF-8. None = binary.
pub fn decode_text(bytes: &[u8]) -> Option<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(rest).into_owned());
    }
    let utf16 = |rest: &[u8], le: bool| -> String {
        let units: Vec<u16> = rest.chunks_exact(2).map(|p| if le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Some(utf16(rest, true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Some(utf16(rest, false));
    }
    if looks_binary(bytes) {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

impl<'a> Indexer<'a> {
    fn delete_ops(rel: &str, existing: bool) -> Vec<IndexOp> {
        if existing { vec![IndexOp::Delete { rel: rel.into() }] } else { vec![] }
    }

    /// Decides what to do with one file. Reads and hashes when needed; writes nothing.
    pub fn prepare_file(&self, rel: &str, abs: &Path, md: &std::fs::Metadata, existing: Option<&FileRow>) -> (FileOutcome, Vec<IndexOp>) {
        let has = existing.is_some();
        if md.file_type().is_symlink() || is_reparse_point(md) || !md.is_file() {
            return (FileOutcome::Skipped(SkipReason::Symlink), Self::delete_ops(rel, has));
        }
        if let Some(r) = self.rules.skip_path(rel, false) {
            return (FileOutcome::Skipped(r), Self::delete_ops(rel, has));
        }
        let size = md.len();
        if size > MAX_FILE_BYTES {
            return (FileOutcome::Skipped(SkipReason::TooLarge), Self::delete_ops(rel, has));
        }
        let mtime = mtime_ms(md);
        if let Some(e) = existing {
            if e.size == size as i64 && e.mtime == mtime {
                return (FileOutcome::Unchanged, vec![]);
            }
        }
        let bytes = match self.fs.read(abs) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (FileOutcome::Removed, Self::delete_ops(rel, has)),
            Err(e) if is_locked_error(&e) => return (FileOutcome::Locked, vec![]),
            Err(_) => return (FileOutcome::Skipped(SkipReason::Unreadable), vec![]),
        };
        let hash = blake3::hash(&bytes).to_hex().to_string();
        if let Some(e) = existing {
            if e.blake3 == hash {
                return (FileOutcome::Touched, vec![IndexOp::Touch { rel: rel.into(), size: size as i64, mtime }]);
            }
        }
        let Some(text) = decode_text(&bytes) else {
            return (FileOutcome::Skipped(SkipReason::Binary), Self::delete_ops(rel, has));
        };
        let (lang, kind) = language_for(rel);
        if kind == FileKind::Code && looks_generated(&text) {
            return (FileOutcome::Skipped(SkipReason::Generated), Self::delete_ops(rel, has));
        }
        if kind == FileKind::Code && matches!(lang, "javascript" | "typescript" | "css" | "json" | "html") && looks_minified(&text) {
            return (FileOutcome::Skipped(SkipReason::Minified), Self::delete_ops(rel, has));
        }
        let safe = redact(&text);
        let (chunks, path_title) = match kind {
            FileKind::Doc => (chunk_doc(&safe).into_iter().map(|c| StoredChunk { chunk: c, kind: "doc" }).collect::<Vec<_>>(), Some(doc_title(&safe))),
            FileKind::Code => (chunk_code(lang, rel, &safe).into_iter().map(|c| StoredChunk { chunk: c, kind: "code" }).collect::<Vec<_>>(), None),
        };
        let n = chunks.len();
        let meta = FileMeta { blake3: hash.clone(), size: size as i64, mtime, language: lang.to_string(), kind: kind.as_str().to_string() };
        (FileOutcome::Indexed { chunks: n, hash }, vec![IndexOp::Replace { rel: rel.into(), meta, chunks, path_title }])
    }

    fn account(stats: &mut RunStats, outcome: &FileOutcome, bytes_hint: u64) {
        match outcome {
            FileOutcome::Indexed { chunks, .. } => {
                stats.files_indexed += 1;
                stats.chunks_written += chunks;
                stats.bytes_read += bytes_hint;
            }
            FileOutcome::Unchanged => stats.files_unchanged += 1,
            FileOutcome::Touched => stats.files_touched += 1,
            FileOutcome::Skipped(r) => stats.skip(*r),
            FileOutcome::Removed => stats.files_removed += 1,
            FileOutcome::Locked => stats.locked += 1,
        }
    }

    /// Indexes (or removes) exactly one file. Idempotent. `rel` must be a clean root-relative path.
    pub fn index_file(&self, rel: &str) -> FileOutcome {
        let abs = self.rules.root().join(rel);
        let existing = self.db.index_file_row(self.scope, rel).ok().flatten();
        let md = match self.fs.metadata(&abs) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if existing.is_some() {
                    let _ = self.db.index_apply(self.scope, self.workspace_id, vec![IndexOp::Delete { rel: rel.into() }]);
                }
                return FileOutcome::Removed;
            }
            Err(e) if is_locked_error(&e) => return FileOutcome::Locked,
            Err(_) => return FileOutcome::Skipped(SkipReason::Unreadable),
        };
        if md.is_dir() {
            return FileOutcome::Skipped(SkipReason::BuiltinDir);
        }
        if let Some(r) = self.rules.check(&abs, false) {
            if existing.is_some() {
                let _ = self.db.index_apply(self.scope, self.workspace_id, vec![IndexOp::Delete { rel: rel.into() }]);
            }
            return FileOutcome::Skipped(r);
        }
        let (outcome, ops) = self.prepare_file(rel, &abs, &md, existing.as_ref());
        if !ops.is_empty() {
            let _ = self.db.index_apply(self.scope, self.workspace_id, ops);
        }
        outcome
    }

    fn walk(&self, base: &Path, cancel: &AtomicBool, stats: &mut RunStats, progress: &mut dyn FnMut(Progress)) -> (Vec<(String, PathBuf, std::fs::Metadata)>, bool) {
        let mut out = vec![];
        let mut complete = true;
        let mut last = Instant::now();
        for entry in self.rules.walker_at(base).build() {
            if cancel.load(Ordering::Relaxed) {
                stats.cancelled = true;
                return (out, false);
            }
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    stats.skip(SkipReason::Unreadable);
                    continue;
                }
            };
            if entry.depth() == 0 || entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let Some(rel) = self.rules.rel_of(entry.path()) else { continue };
            stats.files_seen += 1;
            if let Some(r) = self.rules.skip_path(&rel, false) {
                stats.skip(r);
                continue;
            }
            let Ok(md) = entry.metadata() else {
                stats.skip(SkipReason::Unreadable);
                continue;
            };
            if md.file_type().is_symlink() || is_reparse_point(&md) {
                stats.skip(SkipReason::Symlink);
                continue;
            }
            if out.len() >= MAX_FILES {
                stats.truncated = true;
                stats.skip(SkipReason::TooMany);
                complete = false;
                break;
            }
            out.push((rel, entry.path().to_path_buf(), md));
            if last.elapsed().as_millis() > 150 {
                progress(Progress { phase: "scan", done: out.len(), total: 0, current: String::new() });
                last = Instant::now();
            }
        }
        (out, complete)
    }

    /// Incremental scan of the whole tree (or a sub-folder). Removes files that disappeared or became ignored.
    pub fn scan(&self, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> RunStats {
        self.scan_dir(None, cancel, progress)
    }

    pub fn scan_dir(&self, sub: Option<&str>, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> RunStats {
        let started = Instant::now();
        let mut stats = RunStats::default();
        let base = match sub {
            Some(s) => self.rules.root().join(s),
            None => self.rules.root().to_path_buf(),
        };
        let (files, complete) = self.walk(&base, cancel, &mut stats, progress);
        let existing: HashMap<String, FileRow> = self.db.index_file_rows(self.scope).unwrap_or_default().into_iter().collect();
        let total = files.len();
        let mut seen: HashSet<&str> = HashSet::with_capacity(total);
        let mut ops: Vec<IndexOp> = vec![];
        let mut last = Instant::now();
        for (i, (rel, abs, md)) in files.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                stats.cancelled = true;
                break;
            }
            seen.insert(rel.as_str());
            let (outcome, mut o) = self.prepare_file(rel, abs, md, existing.get(rel));
            Self::account(&mut stats, &outcome, md.len());
            // A locked file keeps its old rows and counts as seen; the watcher retries it.
            ops.append(&mut o);
            if ops.len() >= BATCH_OPS {
                let _ = self.db.index_apply(self.scope, self.workspace_id, std::mem::take(&mut ops));
            }
            if last.elapsed().as_millis() > 100 {
                progress(Progress { phase: "index", done: i + 1, total, current: rel.clone() });
                last = Instant::now();
            }
        }
        if !ops.is_empty() {
            let _ = self.db.index_apply(self.scope, self.workspace_id, std::mem::take(&mut ops));
        }
        // Anything stored under this base that the walk did not see is gone (deleted, renamed, newly ignored).
        if complete && !stats.cancelled {
            let prefix = sub.map(|s| format!("{}/", s.trim_end_matches('/')));
            let stale: Vec<IndexOp> = existing
                .keys()
                .filter(|k| prefix.as_ref().map(|p| k.starts_with(p.as_str())).unwrap_or(true))
                .filter(|k| !seen.contains(k.as_str()))
                .map(|k| IndexOp::Delete { rel: k.clone() })
                .collect();
            stats.files_removed += stale.len();
            for chunk in stale.chunks(BATCH_OPS * 4) {
                let ops: Vec<IndexOp> = chunk.iter().map(|o| match o { IndexOp::Delete { rel } => IndexOp::Delete { rel: rel.clone() }, _ => unreachable!() }).collect();
                let _ = self.db.index_apply(self.scope, self.workspace_id, ops);
            }
        }
        progress(Progress { phase: "index", done: total, total, current: String::new() });
        stats.duration_ms = started.elapsed().as_millis() as u64;
        stats
    }

    /// Applies one coalesced watcher batch. Big batches and ignore-file changes become an incremental rescan.
    pub fn apply_batch(&self, batch: &Batch, cancel: &AtomicBool) -> ApplyResult {
        let mut res = ApplyResult::default();
        if batch.ignore_files_touched {
            self.rules.invalidate();
        }
        if batch.rescan || batch.ignore_files_touched || batch.changed.len() + batch.removed.len() > RESCAN_THRESHOLD {
            res.stats = self.scan(cancel, &mut |_| {});
            res.rescanned = true;
            return res;
        }
        let started = Instant::now();
        let scope_guard = Scope::new(self.rules.root()).ok();
        // Hashes of files that vanished, to recognise renames among the files that appeared.
        let mut gone: HashMap<String, String> = HashMap::new();
        for rel in &batch.removed {
            if let Ok(Some(row)) = self.db.index_file_row(self.scope, rel) {
                gone.insert(row.blake3, rel.clone());
            }
        }
        let mut targets: Vec<&String> = batch.removed.iter().chain(batch.changed.iter()).collect();
        targets.dedup();
        let mut seen = HashSet::new();
        for rel in targets {
            if !seen.insert(rel.clone()) {
                continue;
            }
            let abs = self.rules.root().join(rel);
            match self.fs.metadata(&abs) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    // Deleted file or folder: drop the exact row and everything below it.
                    let _ = self.db.index_apply(self.scope, self.workspace_id, vec![IndexOp::Delete { rel: rel.clone() }, IndexOp::DeleteDir { rel: rel.clone() }]);
                    res.stats.files_removed += 1;
                }
                Err(e) if is_locked_error(&e) => {
                    res.stats.locked += 1;
                    res.locked.push(rel.clone());
                }
                Err(_) => res.stats.skip(SkipReason::Unreadable),
                Ok(md) if md.is_dir() => {
                    if self.rules.check(&abs, true).is_none() {
                        let s = self.scan_dir(Some(rel), cancel, &mut |_| {});
                        res.stats.files_indexed += s.files_indexed;
                        res.stats.chunks_written += s.chunks_written;
                        res.stats.files_removed += s.files_removed;
                    }
                }
                Ok(_) => {
                    // Watcher-provided paths get the full confinement check (symlinks, junctions, reserved names).
                    if let Some(sc) = &scope_guard {
                        if sc.resolve_existing(rel).is_err() {
                            res.stats.skip(SkipReason::Symlink);
                            continue;
                        }
                    }
                    let outcome = self.index_file(rel);
                    if let FileOutcome::Indexed { hash, .. } = &outcome {
                        if let Some(old) = gone.get(hash) {
                            if old != rel && self.db.index_move_pins(self.workspace_id, old, rel).unwrap_or(0) > 0 {
                                res.renames += 1;
                            }
                        }
                    }
                    if outcome == FileOutcome::Locked {
                        res.locked.push(rel.clone());
                    }
                    let bytes = std::fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
                    Self::account(&mut res.stats, &outcome, bytes);
                }
            }
        }
        res.stats.duration_ms = started.elapsed().as_millis() as u64;
        res
    }
}
