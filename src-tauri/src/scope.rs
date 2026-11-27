//! Path confinement for every tool that touches files.
//!
//! Two layers, both platform-independent so the Windows rules are unit-tested on any host:
//!  1. `lexical_components` rejects anything that is not a plain relative path: absolute paths, drive
//!     letters (`C:foo`), UNC / verbatim prefixes, `..`, NTFS alternate data streams, reserved device
//!     names, trailing dots/spaces (Windows silently strips them, so `.git.` would be `.git`), and any
//!     `.git` component (including the `GIT~1` short name and HFS-ignorable-character spellings).
//!  2. `Scope::resolve_*` canonicalises (which follows symlinks and Windows junctions) and requires the
//!     real location to stay under the canonical root, then re-checks for `.git` on the *real* path so a
//!     link named `docs -> .git` cannot smuggle access in.
//!
//! Known limit: a check-then-use race (something swapping a directory for a link between our check and
//! the open) cannot be closed without OS handle-relative opens. The agent has no tool that creates links,
//! and writes go through temp-file + rename, which also defeats hard-link tricks.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum ScopeError {
    #[error("path is empty")]
    Empty,
    #[error("absolute, drive-letter and UNC paths are not allowed; use a path relative to the worktree root")]
    Absolute,
    #[error("`..` is not allowed in paths")]
    ParentDir,
    #[error("`{0}` is not a valid path component")]
    InvalidComponent(String),
    #[error(".git internals are off limits")]
    GitInternals,
    #[error("path resolves outside the worktree (symlink or junction escape)")]
    Escape,
    #[error("no such file or directory: {0}")]
    NotFound(String),
    #[error("io error: {0}")]
    Io(String),
}

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_ignorable(c: char) -> bool {
    // Characters HFS+/APFS ignore when comparing names; git's own dotgit check strips the same set.
    matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}')
}

/// True for `.git`, `GIT~1` (8.3 short name) and spellings that normalise to them.
pub fn is_git_component(name: &str) -> bool {
    let cleaned: String = name.chars().filter(|c| !is_ignorable(*c)).collect();
    let trimmed = cleaned.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    trimmed == ".git" || trimmed == "git~1"
}

/// Splits on both `/` and `\` (whatever the host OS) and validates every component.
pub fn lexical_components(rel: &str) -> Result<Vec<String>, ScopeError> {
    if rel.trim().is_empty() {
        return Err(ScopeError::Empty);
    }
    if rel.contains('\0') {
        return Err(ScopeError::InvalidComponent("NUL".into()));
    }
    let b = rel.as_bytes();
    if matches!(b[0], b'/' | b'\\') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return Err(ScopeError::Absolute);
    }
    let mut out = Vec::new();
    for comp in rel.split(['/', '\\']) {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err(ScopeError::ParentDir);
        }
        if comp.chars().any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
            return Err(ScopeError::InvalidComponent(comp.to_string()));
        }
        if is_git_component(comp) {
            return Err(ScopeError::GitInternals);
        }
        if comp.ends_with('.') || comp.ends_with(' ') {
            return Err(ScopeError::InvalidComponent(comp.to_string()));
        }
        let stem = comp.split('.').next().unwrap_or("").to_ascii_uppercase();
        if RESERVED.contains(&stem.as_str()) {
            return Err(ScopeError::InvalidComponent(comp.to_string()));
        }
        out.push(comp.to_string());
    }
    if out.is_empty() { Err(ScopeError::Empty) } else { Ok(out) }
}

/// Strips the Windows verbatim prefix (`\\?\C:\x` -> `C:\x`, `\\?\UNC\h\s` -> `\\h\s`) for display and for
/// handing paths to child processes. Pure string logic so it is testable everywhere.
pub fn strip_verbatim(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        p.to_string()
    }
}

pub fn display_path(p: &Path) -> String {
    strip_verbatim(&p.to_string_lossy())
}

#[derive(Debug, Clone)]
pub struct Scope {
    root: PathBuf,
}

fn io_err(e: std::io::Error, what: &str) -> ScopeError {
    match e.kind() {
        std::io::ErrorKind::NotFound => ScopeError::NotFound(what.to_string()),
        _ => ScopeError::Io(format!("{what}: {e}")),
    }
}

impl Scope {
    pub fn new(root: &Path) -> Result<Self, ScopeError> {
        let root = std::fs::canonicalize(root).map_err(|e| io_err(e, &root.display().to_string()))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Root-relative path with forward slashes, for results shown to the model and the UI.
    pub fn rel_display(&self, abs: &Path) -> String {
        match abs.strip_prefix(&self.root) {
            Ok(r) if r.as_os_str().is_empty() => ".".into(),
            Ok(r) => r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
            Err(_) => display_path(abs),
        }
    }

    fn check_real(&self, real: &Path) -> Result<(), ScopeError> {
        let rest = real.strip_prefix(&self.root).map_err(|_| ScopeError::Escape)?;
        if rest.components().any(|c| matches!(c, Component::Normal(n) if is_git_component(&n.to_string_lossy()))) {
            return Err(ScopeError::GitInternals);
        }
        Ok(())
    }

    /// `rel` may be `""` / `"."` for the root itself (listing). Everything else goes through the lexical rules.
    pub fn resolve_existing(&self, rel: &str) -> Result<PathBuf, ScopeError> {
        let t = rel.trim();
        let joined = if t.is_empty() || t == "." || t == "./" {
            self.root.clone()
        } else {
            lexical_components(rel)?.iter().fold(self.root.clone(), |p, c| p.join(c))
        };
        let real = std::fs::canonicalize(&joined).map_err(|e| io_err(e, rel))?;
        self.check_real(&real)?;
        Ok(real)
    }

    /// For files that may not exist yet. The deepest existing ancestor is canonicalised and must stay inside
    /// the root; a dangling symlink at the target is refused because its destination cannot be verified.
    pub fn resolve_for_write(&self, rel: &str) -> Result<PathBuf, ScopeError> {
        let comps = lexical_components(rel)?;
        let mut target = self.root.clone();
        for c in &comps {
            target.push(c);
        }
        match std::fs::symlink_metadata(&target) {
            Ok(_) => {
                // Exists (file, dir or link): the real location must be inside.
                let real = std::fs::canonicalize(&target).map_err(|_| ScopeError::Escape)?;
                self.check_real(&real)?;
                return Ok(real);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(e, rel)),
        }
        // Walk up to the deepest ancestor that exists.
        let mut missing: Vec<&String> = Vec::new();
        let mut cur = target.clone();
        let anchor = loop {
            if std::fs::symlink_metadata(&cur).is_ok() {
                break cur.clone();
            }
            let Some(name) = comps.get(comps.len().saturating_sub(missing.len() + 1)) else { return Err(ScopeError::Escape) };
            missing.push(name);
            if !cur.pop() {
                return Err(ScopeError::Escape);
            }
        };
        let real_anchor = std::fs::canonicalize(&anchor).map_err(|_| ScopeError::Escape)?;
        self.check_real(&real_anchor)?;
        let mut out = real_anchor;
        for name in missing.iter().rev() {
            out.push(name);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-scope-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn lexical_accepts_plain_relative_paths_with_either_separator() {
        assert_eq!(lexical_components("src/lib.rs").unwrap(), ["src", "lib.rs"]);
        assert_eq!(lexical_components(r"src\git\mod.rs").unwrap(), ["src", "git", "mod.rs"]);
        assert_eq!(lexical_components("./a//b/./c.txt").unwrap(), ["a", "b", "c.txt"]);
        assert!(lexical_components(".github/workflows/ci.yml").is_ok());
        assert!(lexical_components(".gitignore").is_ok(), ".gitignore is not .git");
        assert!(lexical_components("my.git/x").is_ok(), "only an exact .git component is special");
    }

    #[test]
    fn lexical_rejects_escapes_and_windows_path_forms() {
        use ScopeError::*;
        let cases: Vec<(&str, ScopeError)> = vec![
            ("", Empty), ("   ", Empty), (".", Empty),
            ("/etc/passwd", Absolute), (r"\windows\system32", Absolute),
            (r"C:\Windows\x", Absolute), ("c:/x", Absolute), ("C:foo", Absolute),
            (r"\\server\share\f", Absolute), (r"\\?\C:\x", Absolute), ("//?/C:/x", Absolute), (r"\\.\PhysicalDrive0", Absolute),
            ("../x", ParentDir), ("a/../../b", ParentDir), (r"a\..\b", ParentDir), ("a/..", ParentDir),
            (".git/config", GitInternals), (".GIT/hooks/pre-commit", GitInternals), ("a/.git", GitInternals),
            ("GIT~1/config", GitInternals), (".git./config", GitInternals), (".git /config", GitInternals),
            (".g\u{200c}it/config", GitInternals), (r"sub\.git\HEAD", GitInternals),
        ];
        for (input, want) in cases {
            assert_eq!(lexical_components(input).unwrap_err(), want, "input: {input:?}");
        }
        for bad in ["file.txt:hidden", "a/b:c", "x<y", "x|y", "q?", "star*", "trail.", "trail ", "NUL", "con.txt", "LPT1", "aux", "a/COM3.log", "ctl\u{1}x"] {
            assert!(matches!(lexical_components(bad), Err(InvalidComponent(_))), "should reject {bad:?}, got {:?}", lexical_components(bad));
        }
        assert!(lexical_components("a\0b").is_err());
    }

    #[test]
    fn strip_verbatim_handles_drive_and_unc_forms() {
        assert_eq!(strip_verbatim(r"\\?\C:\Users\me\repo"), r"C:\Users\me\repo");
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        assert_eq!(strip_verbatim("/home/me"), "/home/me");
    }

    #[test]
    fn resolves_inside_root_and_reports_relative_paths() {
        let root = tmp("ok");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "x").unwrap();
        let s = Scope::new(&root).unwrap();
        let real = s.resolve_existing("src/a.rs").unwrap();
        assert_eq!(s.rel_display(&real), "src/a.rs");
        assert_eq!(s.resolve_existing("").unwrap(), s.root());
        assert!(matches!(s.resolve_existing("src/missing.rs"), Err(ScopeError::NotFound(_))));
        // A not-yet-existing file in a not-yet-existing directory is fine for writes.
        let w = s.resolve_for_write("new/deep/file.txt").unwrap();
        assert_eq!(s.rel_display(&w), "new/deep/file.txt");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn dot_git_is_blocked_even_when_it_exists() {
        let root = tmp("git");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "x").unwrap();
        let s = Scope::new(&root).unwrap();
        assert_eq!(s.resolve_existing(".git/config").unwrap_err(), ScopeError::GitInternals);
        assert_eq!(s.resolve_for_write(".git/hooks/pre-commit").unwrap_err(), ScopeError::GitInternals);
        std::fs::remove_dir_all(root).ok();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escapes_are_rejected_for_reads_and_writes() {
        use std::os::unix::fs::symlink;
        let root = tmp("link-root");
        let outside = tmp("link-outside");
        std::fs::write(outside.join("secret.txt"), "top secret").unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "x").unwrap();
        symlink(outside.join("secret.txt"), root.join("leak.txt")).unwrap(); // file link out
        symlink(&outside, root.join("outdir")).unwrap(); // dir link out
        symlink("/definitely/not/there", root.join("dangling")).unwrap();
        symlink(root.join(".git"), root.join("docs")).unwrap(); // link INTO .git
        symlink(root.join("real.txt"), root.join("inside-link")).unwrap(); // harmless link
        std::fs::write(root.join("real.txt"), "ok").unwrap();

        let s = Scope::new(&root).unwrap();
        assert_eq!(s.resolve_existing("leak.txt").unwrap_err(), ScopeError::Escape);
        assert_eq!(s.resolve_existing("outdir/secret.txt").unwrap_err(), ScopeError::Escape);
        assert_eq!(s.resolve_for_write("leak.txt").unwrap_err(), ScopeError::Escape);
        assert_eq!(s.resolve_for_write("outdir/new.txt").unwrap_err(), ScopeError::Escape, "new file under a linked dir");
        assert_eq!(s.resolve_for_write("outdir/a/b/new.txt").unwrap_err(), ScopeError::Escape, "deep new path under a linked dir");
        assert_eq!(s.resolve_for_write("dangling").unwrap_err(), ScopeError::Escape);
        assert_eq!(s.resolve_existing("docs/config").unwrap_err(), ScopeError::GitInternals);
        assert!(s.resolve_existing("inside-link").is_ok(), "a link that stays inside is fine");
        // The sibling directory whose name merely starts with the root's name must not pass a string-prefix check.
        let sibling = PathBuf::from(format!("{}-evil", root.display()));
        std::fs::create_dir_all(&sibling).unwrap();
        symlink(&sibling, root.join("sib")).unwrap();
        assert_eq!(s.resolve_existing("sib").unwrap_err(), ScopeError::Escape);
        for d in [root, outside, sibling] {
            std::fs::remove_dir_all(d).ok();
        }
    }

    /// Windows-only: junctions need no privileges (`mklink /J`). Not run in the Linux sandbox.
    #[cfg(windows)]
    #[test]
    fn junction_escape_is_rejected() {
        let root = tmp("junc-root");
        let outside = tmp("junc-outside");
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        let link = root.join("jn");
        let status = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&outside).status().unwrap();
        assert!(status.success());
        let s = Scope::new(&root).unwrap();
        assert_eq!(s.resolve_existing("jn/secret.txt").unwrap_err(), ScopeError::Escape);
        assert_eq!(s.resolve_for_write("jn/new.txt").unwrap_err(), ScopeError::Escape);
        std::fs::remove_dir(&link).ok();
        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(outside).ok();
    }
}
