//! `git status --porcelain=v2 -z --branch` parsed into a structure the UI and the agent can use.

use super::cli::{git, GitResult};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Changed,
    Renamed,
    Unmerged,
    Untracked,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusEntry {
    pub path: String,
    pub orig_path: Option<String>,
    /// Index (staged) column, `.` when unchanged.
    pub index: char,
    /// Working-tree column, `.` when unchanged.
    pub worktree: char,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoStatus {
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub entries: Vec<StatusEntry>,
    pub clean: bool,
}

fn xy(s: &str) -> (char, char) {
    let mut c = s.chars();
    (c.next().unwrap_or('.'), c.next().unwrap_or('.'))
}

pub fn parse_status(raw: &str) -> RepoStatus {
    let mut st = RepoStatus::default();
    let mut recs = raw.split('\0').filter(|r| !r.is_empty());
    while let Some(rec) = recs.next() {
        if let Some(h) = rec.strip_prefix("# ") {
            if let Some(v) = h.strip_prefix("branch.head ") {
                st.branch = (v != "(detached)").then(|| v.to_string());
            } else if let Some(v) = h.strip_prefix("branch.oid ") {
                st.head_sha = (v != "(initial)").then(|| v.to_string());
            }
            continue;
        }
        let kind = rec.as_bytes().first().copied();
        match kind {
            Some(b'1') => {
                let f: Vec<&str> = rec.splitn(9, ' ').collect();
                if f.len() == 9 {
                    let (index, worktree) = xy(f[1]);
                    st.entries.push(StatusEntry { path: f[8].into(), orig_path: None, index, worktree, kind: EntryKind::Changed });
                }
            }
            Some(b'2') => {
                let f: Vec<&str> = rec.splitn(10, ' ').collect();
                let orig = recs.next().map(str::to_string); // the original path is the NEXT NUL-terminated record
                if f.len() == 10 {
                    let (index, worktree) = xy(f[1]);
                    st.entries.push(StatusEntry { path: f[9].into(), orig_path: orig, index, worktree, kind: EntryKind::Renamed });
                }
            }
            Some(b'u') => {
                let f: Vec<&str> = rec.splitn(11, ' ').collect();
                if f.len() == 11 {
                    let (index, worktree) = xy(f[1]);
                    st.entries.push(StatusEntry { path: f[10].into(), orig_path: None, index, worktree, kind: EntryKind::Unmerged });
                }
            }
            Some(b'?') => st.entries.push(StatusEntry { path: rec[2..].into(), orig_path: None, index: '?', worktree: '?', kind: EntryKind::Untracked }),
            Some(b'!') => st.entries.push(StatusEntry { path: rec[2..].into(), orig_path: None, index: '!', worktree: '!', kind: EntryKind::Ignored }),
            _ => {}
        }
    }
    st.clean = !st.entries.iter().any(|e| e.kind != EntryKind::Ignored);
    st
}

pub fn status(worktree: &Path) -> GitResult<RepoStatus> {
    let raw = git(worktree, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all"])?;
    Ok(parse_status(&raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_branch_headers_changes_renames_untracked_and_paths_with_spaces() {
        let raw = [
            "# branch.oid 0123456789abcdef0123456789abcdef01234567",
            "# branch.head conduit/issue-7",
            "1 .M N... 100644 100644 100644 aaaa bbbb src/my file.rs",
            "1 A. N... 000000 100644 100644 0000 cccc new.txt",
            "2 R. N... 100644 100644 100644 dddd eeee R100 src/renamed.rs",
            "src/old name.rs",
            "u UU N... 100644 100644 100644 100644 a b c conflict.rs",
            "? notes/todo.md",
            "! target/debug",
            "",
        ]
        .join("\0");
        let s = parse_status(&raw);
        assert_eq!(s.branch.as_deref(), Some("conduit/issue-7"));
        assert_eq!(s.head_sha.as_deref().map(str::len), Some(40));
        assert_eq!(s.entries.len(), 6);
        assert_eq!((s.entries[0].path.as_str(), s.entries[0].index, s.entries[0].worktree), ("src/my file.rs", '.', 'M'));
        assert_eq!((s.entries[1].index, s.entries[1].kind), ('A', EntryKind::Changed));
        assert_eq!((s.entries[2].path.as_str(), s.entries[2].orig_path.as_deref(), s.entries[2].kind), ("src/renamed.rs", Some("src/old name.rs"), EntryKind::Renamed));
        assert_eq!(s.entries[3].kind, EntryKind::Unmerged);
        assert_eq!((s.entries[4].path.as_str(), s.entries[4].kind), ("notes/todo.md", EntryKind::Untracked));
        assert!(!s.clean);
    }

    #[test]
    fn clean_repo_and_detached_head() {
        let s = parse_status("# branch.oid abc\0# branch.head (detached)\0! ignored.log\0");
        assert!(s.clean && s.branch.is_none() && s.entries.len() == 1);
        let initial = parse_status("# branch.oid (initial)\0# branch.head main\0");
        assert!(initial.head_sha.is_none() && initial.clean);
    }
}
