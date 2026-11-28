//! What the indexer is allowed to look at.
//!
//! Layers, cheapest first:
//!  1. Name rules (pure, no I/O): built-in skip folders, secret and key files, lockfiles, binary extensions,
//!     minified/generated names. `.git` and secrets can never be re-included.
//!  2. Per-workspace patterns: `exclude` (extra ignores) and `include` (re-enables a built-in skip folder such as
//!     `build/`), both with full gitignore syntax, stored in `workspaces.ignore_overrides_json`.
//!  3. `.gitignore` (nested, negation), `.git/info/exclude`, the global excludes file and `.conduitignore`.
//!     The directory walker gets this from the `ignore` crate; single paths (watcher events, tools) go through
//!     `GitignoreStack`, a small re-implementation of git's precedence that a test checks against the walker.
//!  4. Content rules (after a read): NUL sniffing, `@generated` headers, minified one-line bundles.

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::WalkBuilder;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const MAX_FILE_BYTES: u64 = 1_048_576;
pub const MAX_FILES: usize = 50_000;

pub const BUILTIN_SKIP_DIRS: &[&str] = &[
    ".git", "target", "node_modules", "dist", "build", "out", ".next", ".nuxt", ".svelte-kit", "__pycache__", ".venv", "venv",
    ".tox", ".mypy_cache", ".pytest_cache", ".ruff_cache", ".gradle", ".idea", ".turbo", ".cache", ".parcel-cache", "coverage",
    "vendor", ".pnpm-store", ".yarn", "bower_components", "obj",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    GitInternals,
    BuiltinDir,
    UserExclude,
    Secret,
    Lockfile,
    BinaryExt,
    Minified,
    Generated,
    Binary,
    TooLarge,
    Symlink,
    Gitignore,
    Unreadable,
    Locked,
    TooMany,
}

impl SkipReason {
    pub fn label(self) -> &'static str {
        match self {
            SkipReason::GitInternals => "git_internals",
            SkipReason::BuiltinDir => "builtin_dir",
            SkipReason::UserExclude => "user_exclude",
            SkipReason::Secret => "secret",
            SkipReason::Lockfile => "lockfile",
            SkipReason::BinaryExt => "binary_ext",
            SkipReason::Minified => "minified",
            SkipReason::Generated => "generated",
            SkipReason::Binary => "binary",
            SkipReason::TooLarge => "too_large",
            SkipReason::Symlink => "symlink",
            SkipReason::Gitignore => "gitignore",
            SkipReason::Unreadable => "unreadable",
            SkipReason::Locked => "locked",
            SkipReason::TooMany => "too_many_files",
        }
    }
}

// ------------------------------------------------------------------ name rules

pub fn builtin_skip_dir(name: &str) -> bool {
    BUILTIN_SKIP_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
}

fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, e)) if !stem.is_empty() => e.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// `.env*`, private keys, certificates, credential stores. Never indexed, never returned to a model.
pub fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n == ".env" || n.starts_with(".env.") || n == ".envrc" {
        return true;
    }
    if matches!(
        n.as_str(),
        "id_rsa" | "id_dsa" | "id_ecdsa" | "id_ed25519" | ".npmrc" | ".pypirc" | ".netrc" | "_netrc" | ".pgpass" | ".git-credentials"
            | "credentials" | "credentials.json" | "secrets.json" | "secrets.yaml" | "secrets.yml" | "secrets.toml" | ".htpasswd" | "htpasswd"
    ) {
        return true;
    }
    if matches!(ext_of(&n).as_str(), "pem" | "key" | "p12" | "pfx" | "crt" | "cer" | "der" | "jks" | "keystore" | "ppk" | "kdbx" | "gpg" | "tfstate") {
        return true;
    }
    n.ends_with(".json") && (n.contains("client_secret") || n.contains("service-account") || n.contains("serviceaccount"))
}

pub fn is_lockfile_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "bun.lockb" | "bun.lock" | "cargo.lock" | "poetry.lock" | "uv.lock"
            | "pipfile.lock" | "composer.lock" | "gemfile.lock" | "go.sum" | "npm-shrinkwrap.json" | "flake.lock" | "pubspec.lock"
            | "packages.lock.json" | "gradle.lockfile"
    )
}

pub fn is_binary_ext(name: &str) -> bool {
    matches!(
        ext_of(name).as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "ico" | "icns" | "bmp" | "tif" | "tiff" | "psd" | "svg" | "svgz" | "pdf" | "zip" | "tar" | "gz"
            | "tgz" | "7z" | "rar" | "xz" | "bz2" | "zst" | "exe" | "dll" | "so" | "dylib" | "a" | "lib" | "o" | "obj" | "class" | "jar" | "war"
            | "wasm" | "pdb" | "node" | "bin" | "dat" | "db" | "sqlite" | "sqlite3" | "mp3" | "mp4" | "mov" | "avi" | "mkv" | "wav" | "flac"
            | "ogg" | "webm" | "ttf" | "otf" | "woff" | "woff2" | "eot" | "iso" | "dmg" | "msi" | "pyc" | "pyo" | "rlib" | "rmeta" | "docx"
            | "xlsx" | "pptx" | "ds_store"
    )
}

pub fn generated_or_minified_name(name: &str) -> Option<SkipReason> {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".min.js") || n.ends_with(".min.css") || n.ends_with(".min.mjs") || n.ends_with(".bundle.js") || n.ends_with(".chunk.js") || n.ends_with(".map") {
        return Some(SkipReason::Minified);
    }
    if n.ends_with(".pb.go") || n.ends_with("_pb2.py") || n.ends_with(".gen.go") || n.ends_with("_generated.rs") || n.contains(".generated.") {
        return Some(SkipReason::Generated);
    }
    None
}

/// Name-only decision for one path component. `is_dir` selects the folder rules.
pub fn name_skip(name: &str, is_dir: bool) -> Option<SkipReason> {
    if crate::scope::is_git_component(name) {
        return Some(SkipReason::GitInternals);
    }
    if is_dir {
        return builtin_skip_dir(name).then_some(SkipReason::BuiltinDir);
    }
    if is_secret_name(name) {
        return Some(SkipReason::Secret);
    }
    if is_lockfile_name(name) {
        return Some(SkipReason::Lockfile);
    }
    if is_binary_ext(name) {
        return Some(SkipReason::BinaryExt);
    }
    generated_or_minified_name(name)
}

// ------------------------------------------------------------------ content rules

pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

pub fn looks_generated(text: &str) -> bool {
    let head: String = text.lines().take(6).collect::<Vec<_>>().join("\n").to_ascii_lowercase();
    head.contains("@generated") || (head.contains("code generated") && head.contains("do not edit")) || head.contains("this file is automatically generated") || head.contains("this file was automatically generated")
}

pub fn looks_minified(text: &str) -> bool {
    let sample = &text[..text.len().min(64 * 1024)];
    let (mut lines, mut max) = (0usize, 0usize);
    for l in sample.lines() {
        lines += 1;
        max = max.max(l.len());
    }
    lines > 0 && max > 1000 && sample.len() / lines > 200
}

// ------------------------------------------------------------------ gitignore stack (single-path decisions)

struct GitignoreStack {
    root: PathBuf,
    ci: bool,
    base: Vec<Gitignore>,
    cache: Mutex<HashMap<PathBuf, Option<Arc<Gitignore>>>>,
}

fn builder_for(dir: &Path, ci: bool) -> GitignoreBuilder {
    let mut b = GitignoreBuilder::new(dir);
    let _ = b.case_insensitive(ci);
    b
}

impl GitignoreStack {
    fn new(root: &Path, ci: bool) -> Self {
        let mut base = vec![];
        let (global, _err) = Gitignore::global();
        if !global.is_empty() {
            base.push(global);
        }
        let exclude = root.join(".git").join("info").join("exclude");
        if exclude.is_file() {
            let mut b = builder_for(root, ci);
            let _ = b.add(&exclude);
            if let Ok(g) = b.build() {
                base.push(g);
            }
        }
        Self { root: root.to_path_buf(), ci, base, cache: Mutex::new(HashMap::new()) }
    }

    fn matcher(&self, dir: &Path) -> Option<Arc<Gitignore>> {
        if let Some(hit) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(dir) {
            return hit.clone();
        }
        let mut b = builder_for(dir, self.ci);
        let mut any = false;
        for f in [".gitignore", ".conduitignore"] {
            let p = dir.join(f);
            if p.is_file() {
                any = true;
                let _ = b.add(&p);
            }
        }
        let built = if any { b.build().ok().filter(|g| !g.is_empty()).map(Arc::new) } else { None };
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(dir.to_path_buf(), built.clone());
        built
    }

    fn invalidate(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Verdict of the rules for exactly this path (parents are checked by the caller): Some(true) = ignored,
    /// Some(false) = explicitly re-included, None = no rule matched. Deeper files override shallower ones.
    fn verdict(&self, abs: &Path, is_dir: bool) -> Option<bool> {
        let rel_root = abs.strip_prefix(&self.root).ok()?;
        let mut out = None;
        for g in &self.base {
            match g.matched(rel_root, is_dir) {
                ignore::Match::Ignore(_) => out = Some(true),
                ignore::Match::Whitelist(_) => out = Some(false),
                ignore::Match::None => {}
            }
        }
        // Every directory from the root down to the file's parent contributes its own ignore files.
        let mut dir = self.root.clone();
        let comps: Vec<_> = rel_root.components().collect();
        for i in 0..comps.len() {
            if let Some(g) = self.matcher(&dir) {
                if let Ok(rel) = abs.strip_prefix(&dir) {
                    match g.matched(rel, is_dir) {
                        ignore::Match::Ignore(_) => out = Some(true),
                        ignore::Match::Whitelist(_) => out = Some(false),
                        ignore::Match::None => {}
                    }
                }
            }
            if i + 1 < comps.len() {
                dir.push(comps[i].as_os_str());
            }
        }
        out
    }

    fn is_ignored(&self, abs: &Path, is_dir: bool) -> bool {
        let Ok(rel) = abs.strip_prefix(&self.root) else { return false };
        let comps: Vec<_> = rel.components().collect();
        let mut cur = self.root.clone();
        for (i, c) in comps.iter().enumerate() {
            cur.push(c.as_os_str());
            let dir_flag = if i + 1 == comps.len() { is_dir } else { true };
            if self.verdict(&cur, dir_flag) == Some(true) {
                return true;
            }
        }
        false
    }
}

// ------------------------------------------------------------------ Rules

struct RulesInner {
    root: PathBuf,
    alt_roots: Vec<PathBuf>,
    ci: bool,
    extra: Option<Gitignore>,
    include: Option<Gitignore>,
    stack: GitignoreStack,
}

#[derive(Clone)]
pub struct Rules {
    inner: Arc<RulesInner>,
}

fn user_matcher(root: &Path, patterns: &[String], ci: bool) -> Option<Gitignore> {
    let lines: Vec<&str> = patterns.iter().map(|p| p.trim()).filter(|p| !p.is_empty() && !p.starts_with('#')).collect();
    if lines.is_empty() {
        return None;
    }
    let mut b = builder_for(root, ci);
    for l in lines {
        let _ = b.add_line(None, &l.replace('\\', "/"));
    }
    b.build().ok().filter(|g| !g.is_empty())
}

pub fn normalize_rel(s: &str) -> String {
    s.replace('\\', "/").trim_start_matches("./").trim_matches('/').to_string()
}

impl Rules {
    /// `root` should be the canonical workspace (or worktree) root; `exclude`/`include` are gitignore-syntax lines.
    pub fn new(root: &Path, exclude: &[String], include: &[String]) -> Rules {
        let ci = cfg!(any(windows, target_os = "macos"));
        let stripped = PathBuf::from(crate::scope::display_path(root));
        let alt_roots = if stripped != root { vec![stripped] } else { vec![] };
        Rules {
            inner: Arc::new(RulesInner {
                root: root.to_path_buf(),
                alt_roots,
                ci,
                extra: user_matcher(root, exclude, ci),
                include: user_matcher(root, include, ci),
                stack: GitignoreStack::new(root, ci),
            }),
        }
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Call when a `.gitignore` / `.conduitignore` changed so cached matchers are rebuilt.
    pub fn invalidate(&self) {
        self.inner.stack.invalidate();
    }

    /// Root-relative path with forward slashes, accepting the canonical root, its `\\?\`-stripped form, and (on
    /// Windows / macOS) any letter case.
    pub fn rel_of(&self, abs: &Path) -> Option<String> {
        let i = &self.inner;
        for root in std::iter::once(&i.root).chain(i.alt_roots.iter()) {
            if let Ok(r) = abs.strip_prefix(root) {
                return Some(r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
            }
        }
        if i.ci {
            let a = crate::scope::display_path(abs).replace('\\', "/").to_lowercase();
            for root in std::iter::once(&i.root).chain(i.alt_roots.iter()) {
                let r = crate::scope::display_path(root).replace('\\', "/").to_lowercase();
                let r = r.trim_end_matches('/');
                if let Some(rest) = a.strip_prefix(r) {
                    if rest.is_empty() || rest.starts_with('/') {
                        // Keep the caller's casing for the tail.
                        let orig = crate::scope::display_path(abs).replace('\\', "/");
                        return Some(orig[r.len()..].trim_start_matches('/').to_string());
                    }
                }
            }
        }
        None
    }

    fn include_matches(&self, rel: &str, is_dir: bool) -> bool {
        self.inner.include.as_ref().map(|g| g.matched_path_or_any_parents(rel, is_dir).is_ignore()).unwrap_or(false)
    }

    /// Path-only skip decision (no I/O, no .gitignore): built-ins, secrets, lockfiles, binary extensions,
    /// minified/generated names and the user's extra patterns. `rel` uses `/` (backslashes are accepted).
    pub fn skip_path(&self, rel: &str, is_dir: bool) -> Option<SkipReason> {
        let rel = normalize_rel(rel);
        if rel.is_empty() {
            return None;
        }
        let comps: Vec<&str> = rel.split('/').collect();
        for (i, c) in comps.iter().enumerate() {
            let last = i + 1 == comps.len();
            let dir = !last || is_dir;
            match name_skip(c, dir) {
                Some(SkipReason::GitInternals) => return Some(SkipReason::GitInternals),
                Some(SkipReason::BuiltinDir) => {
                    let upto = comps[..=i].join("/");
                    if !self.include_matches(&upto, true) {
                        return Some(SkipReason::BuiltinDir);
                    }
                }
                Some(other) if last => return Some(other),
                _ => {}
            }
        }
        if let Some(g) = &self.inner.extra {
            if g.matched_path_or_any_parents(&rel, is_dir).is_ignore() {
                return Some(SkipReason::UserExclude);
            }
        }
        None
    }

    /// Full path decision for one absolute path: name rules, user patterns, then the gitignore stack.
    pub fn check(&self, abs: &Path, is_dir: bool) -> Option<SkipReason> {
        let rel = self.rel_of(abs)?;
        if let Some(r) = self.skip_path(&rel, is_dir) {
            return Some(r);
        }
        let canon = self.inner.root.join(&rel);
        self.inner.stack.is_ignored(&canon, is_dir).then_some(SkipReason::Gitignore)
    }

    /// Folder prune test used by stack detection (relative path, forward slashes).
    pub fn prune_dir(&self, rel: &str) -> bool {
        self.skip_path(rel, true).is_some() || self.inner.stack.is_ignored(&self.inner.root.join(normalize_rel(rel)), true)
    }

    /// The directory walker: gitignore-aware (nested, negation, global and `.git/info/exclude`), applies even
    /// outside a git repo, never follows symlinks, prunes built-in/user-excluded folders and reparse points.
    pub fn walker(&self) -> WalkBuilder {
        self.walker_at(&self.inner.root)
    }

    /// Same walker rooted at a sub-folder (a directory event from the watcher).
    pub fn walker_at(&self, base: &Path) -> WalkBuilder {
        let mut b = WalkBuilder::new(base);
        b.hidden(false)
            .follow_links(false)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .ignore(false)
            .require_git(false)
            .parents(true)
            .ignore_case_insensitive(self.inner.ci)
            .add_custom_ignore_filename(".conduitignore")
            .sort_by_file_path(|a, b| a.cmp(b));
        let me = self.clone();
        b.filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            let ft = e.file_type();
            let is_dir = ft.map(|t| t.is_dir()).unwrap_or(false);
            if crate::scope::is_git_component(&e.file_name().to_string_lossy()) {
                return false;
            }
            if !is_dir {
                return true; // files are classified (and counted) by the scanner
            }
            if e.path_is_symlink() || e.metadata().map(|m| is_reparse_point(&m)).unwrap_or(false) {
                return false;
            }
            match me.rel_of(e.path()) {
                Some(rel) => me.skip_path(&rel, true).is_none(),
                None => false,
            }
        });
        b
    }
}

#[cfg(windows)]
pub fn is_reparse_point(md: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT: symlinks and junctions
}
#[cfg(not(windows))]
pub fn is_reparse_point(_md: &std::fs::Metadata) -> bool {
    false
}
