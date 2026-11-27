//! Finds the executable for a bare program name the way a careful launcher should:
//! * only directories on PATH are searched, never the working directory (a repo that ships `git.exe` or
//!   `cargo.cmd` must not get to run it),
//! * on Windows only PATHEXT extensions are tried, so npm-style `pnpm.cmd` shims are found while the
//!   extension-less POSIX `pnpm` script that sits next to them is ignored.
//! The pure core takes PATH/PATHEXT as arguments so it is tested on every host.

use std::path::{Path, PathBuf};

pub fn resolve_with(name: &str, path_var: &str, pathext: &str, windows: bool) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var).filter(|d| !d.as_os_str().is_empty() && d.is_absolute()).collect();
    if windows {
        let exts: Vec<String> = pathext.split(';').map(|e| e.trim().to_lowercase()).filter(|e| e.starts_with('.')).collect();
        let lower = name.to_lowercase();
        let has_ext = exts.iter().any(|e| lower.ends_with(e.as_str()));
        for d in &dirs {
            if has_ext && d.join(name).is_file() {
                return Some(d.join(name));
            }
            for e in &exts {
                let cand = d.join(format!("{name}{e}"));
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    } else {
        dirs.iter().map(|d| d.join(name)).find(|c| is_executable(c))
    }
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}
#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// Resolves against the real environment.
pub fn resolve_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var("PATH").or_else(|_| std::env::var("Path")).unwrap_or_default();
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    resolve_with(name, &path, &pathext, cfg!(windows))
}

/// `.cmd` / `.bat` shims run through cmd.exe. Rust escapes their arguments safely (and refuses ones it
/// cannot escape), but callers may want to know.
pub fn is_batch_shim(p: &Path) -> bool {
    matches!(p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref(), Some("cmd") | Some("bat"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-resolve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn touch(p: &Path, exec: bool) {
        std::fs::write(p, "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 })).unwrap();
        }
        let _ = exec;
    }
    fn join_path(dirs: &[&Path]) -> String {
        std::env::join_paths(dirs).unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn windows_rules_find_cmd_shims_and_ignore_extensionless_scripts() {
        let (npm, tools) = (dir(), dir());
        touch(&npm.join("pnpm"), true); // the POSIX shell shim npm drops next to pnpm.cmd
        touch(&npm.join("pnpm.cmd"), true);
        touch(&tools.join("git.exe"), true);
        let path = join_path(&[&npm, &tools]);
        let ext = ".COM;.EXE;.BAT;.CMD";
        assert_eq!(resolve_with("pnpm", &path, ext, true), Some(npm.join("pnpm.cmd")));
        assert_eq!(resolve_with("git", &path, ext, true), Some(tools.join("git.exe")));
        assert_eq!(resolve_with("pnpm.cmd", &path, ext, true), Some(npm.join("pnpm.cmd")), "explicit extension is honoured");
        assert_eq!(resolve_with("node", &path, ext, true), None);
        assert!(is_batch_shim(&npm.join("pnpm.cmd")) && !is_batch_shim(&tools.join("git.exe")));
    }

    #[test]
    fn path_order_wins_and_relative_or_empty_path_entries_are_ignored() {
        let (a, b) = (dir(), dir());
        touch(&a.join("cargo.exe"), true);
        touch(&b.join("cargo.exe"), true);
        let ext = ".EXE;.CMD";
        assert_eq!(resolve_with("cargo", &join_path(&[&a, &b]), ext, true), Some(a.join("cargo.exe")));
        assert_eq!(resolve_with("cargo", &join_path(&[&b, &a]), ext, true), Some(b.join("cargo.exe")));
        // "." and "" would mean the current directory on Windows: never searched.
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert_eq!(resolve_with("cargo", &format!(".{sep}{sep}relative/dir"), ext, true), None);
    }

    #[test]
    fn names_with_separators_never_resolve() {
        let d = dir();
        touch(&d.join("tool.exe"), true);
        let p = join_path(&[&d]);
        for n in ["", "..\\tool", "sub/tool", "C:\\x\\tool.exe", "/usr/bin/git"] {
            assert_eq!(resolve_with(n, &p, ".EXE", true), None, "{n:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_requires_the_executable_bit() {
        let d = dir();
        touch(&d.join("runme"), true);
        touch(&d.join("plain"), false);
        let p = join_path(&[&d]);
        assert_eq!(resolve_with("runme", &p, "", false), Some(d.join("runme")));
        assert_eq!(resolve_with("plain", &p, "", false), None);
    }
}
