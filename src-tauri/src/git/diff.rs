//! Structured diffs for the UI: `git diff` unified output parsed into files, hunks and numbered lines.
//! The parser is pure (string in, structure out) and uses hunk line counts, not line prefixes, to decide
//! where a hunk ends, so a deleted line whose text starts with `-- ` is never mistaken for a file header.

use super::cli::{git, run_git_raw, GitError, GitResult, DEFAULT_TIMEOUT};
use serde::Serialize;
use std::path::Path;

pub const MAX_DIFF_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LINES_PER_FILE: usize = 4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Add,
    Del,
    Ctx,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    pub text: String,
    /// `\ No newline at end of file` followed this line.
    pub no_newline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    pub header: String,
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub section: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    pub hunks: Vec<Hunk>,
    /// Some lines were dropped to keep the payload small; additions/deletions still count everything.
    pub truncated: bool,
    pub mode_change: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSet {
    pub files: Vec<FileDiff>,
    pub additions: u32,
    pub deletions: u32,
    /// The whole diff was larger than MAX_DIFF_BYTES and was cut.
    pub truncated: bool,
}

/// Git quotes names containing tab, newline, `"`, `\` or (with quotepath on) non-ASCII bytes.
pub fn unquote_c(s: &str) -> String {
    let Some(inner) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) else { return s.to_string() };
    let b = inner.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        if b[i] != b'\\' || i + 1 >= b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        match b[i] {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'"' => out.push(b'"'),
            b'\\' => out.push(b'\\'),
            d @ b'0'..=b'7' => {
                let mut v = (d - b'0') as u32;
                let mut n = 1;
                while n < 3 && i + 1 < b.len() && matches!(b[i + 1], b'0'..=b'7') {
                    i += 1;
                    v = v * 8 + (b[i] - b'0') as u32;
                    n += 1;
                }
                out.push(v as u8);
            }
            other => {
                out.push(b'\\');
                out.push(other);
            }
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_prefix_path(p: &str, prefix: &str) -> String {
    let p = p.split('\t').next().unwrap_or(p); // git appends a tab after names with spaces
    let u = unquote_c(p.trim_end());
    u.strip_prefix(prefix).map(str::to_string).unwrap_or(u)
}

/// `diff --git a/X b/Y`: used only when no `---`/`+++`/rename lines exist (binary, mode-only).
fn header_path(rest: &str) -> String {
    let rest = rest.trim();
    if let Some(stripped) = rest.strip_prefix("a/") {
        // Same path on both sides => length is odd and halves match.
        for (i, _) in stripped.match_indices(" b/") {
            if stripped[..i] == stripped[i + 3..] {
                return stripped[..i].to_string();
            }
        }
        if let Some(i) = stripped.rfind(" b/") {
            return stripped[i + 3..].to_string();
        }
    }
    rest.to_string()
}

fn parse_range(s: &str) -> Option<(u32, u32)> {
    let s = s.trim_start_matches(['-', '+']);
    let mut it = s.splitn(2, ',');
    let start = it.next()?.parse().ok()?;
    let len = match it.next() {
        Some(l) => l.parse().ok()?,
        None => 1,
    };
    Some((start, len))
}

fn parse_hunk_header(line: &str) -> Option<Hunk> {
    // @@ -a,b +c,d @@ section
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let mut parts = rest[..end].split(' ');
    let (os, ol) = parse_range(parts.next()?)?;
    let (ns, nl) = parse_range(parts.next()?)?;
    let section = rest[end + 3..].trim().to_string();
    Some(Hunk { header: line.to_string(), old_start: os, old_lines: ol, new_start: ns, new_lines: nl, section, lines: vec![] })
}

pub fn parse_unified_diff(input: &str) -> DiffSet {
    let mut set = DiffSet::default();
    let mut cur: Option<FileDiff> = None;
    let mut hunk: Option<(Hunk, u32, u32, u32, u32)> = None; // hunk, old_left, new_left, next_old_no, next_new_no
    let mut lines_kept = 0usize;

    fn close_hunk(cur: &mut Option<FileDiff>, hunk: &mut Option<(Hunk, u32, u32, u32, u32)>) {
        if let (Some(f), Some((h, ..))) = (cur.as_mut(), hunk.take()) {
            f.hunks.push(h);
        }
    }
    fn close_file(set: &mut DiffSet, cur: &mut Option<FileDiff>, hunk: &mut Option<(Hunk, u32, u32, u32, u32)>) {
        close_hunk(cur, hunk);
        if let Some(f) = cur.take() {
            set.additions += f.additions;
            set.deletions += f.deletions;
            set.files.push(f);
        }
    }

    for raw_line in input.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);

        // Inside a hunk the declared counts decide what a line is.
        if let Some((h, old_left, new_left, old_no, new_no)) = hunk.as_mut() {
            if *old_left > 0 || *new_left > 0 {
                let f = cur.as_mut().expect("hunk implies file");
                let (kind, text) = match line.as_bytes().first() {
                    Some(b'+') if *new_left > 0 => (LineKind::Add, &line[1..]),
                    Some(b'-') if *old_left > 0 => (LineKind::Del, &line[1..]),
                    Some(b' ') => (LineKind::Ctx, &line[1..]),
                    None => (LineKind::Ctx, ""), // an empty context line whose single space was stripped
                    Some(b'\\') => {
                        if let Some(last) = h.lines.last_mut() {
                            last.no_newline = true;
                        }
                        continue;
                    }
                    _ => (LineKind::Ctx, line),
                };
                let (o, n) = match kind {
                    LineKind::Add => (None, Some(*new_no)),
                    LineKind::Del => (Some(*old_no), None),
                    LineKind::Ctx => (Some(*old_no), Some(*new_no)),
                };
                if kind != LineKind::Add {
                    *old_left = old_left.saturating_sub(1);
                    *old_no += 1;
                }
                if kind != LineKind::Del {
                    *new_left = new_left.saturating_sub(1);
                    *new_no += 1;
                }
                match kind {
                    LineKind::Add => f.additions += 1,
                    LineKind::Del => f.deletions += 1,
                    LineKind::Ctx => {}
                }
                if lines_kept < MAX_LINES_PER_FILE {
                    h.lines.push(DiffLine { kind, old_no: o, new_no: n, text: text.to_string(), no_newline: false });
                    lines_kept += 1;
                } else {
                    f.truncated = true;
                }
                continue;
            }
            // Counts exhausted: a trailing "\ No newline" marker may still follow the last line.
            if line.starts_with('\\') {
                if let Some(last) = h.lines.last_mut() {
                    last.no_newline = true;
                }
                continue;
            }
        }

        if let Some(rest) = line.strip_prefix("diff --git ") {
            close_file(&mut set, &mut cur, &mut hunk);
            lines_kept = 0;
            cur = Some(FileDiff {
                path: header_path(rest),
                old_path: None,
                status: FileStatus::Modified,
                binary: false,
                additions: 0,
                deletions: 0,
                hunks: vec![],
                truncated: false,
                mode_change: None,
            });
            continue;
        }
        let Some(f) = cur.as_mut() else { continue };

        if line.starts_with("@@ ") {
            close_hunk(&mut cur, &mut hunk);
            if let Some(h) = parse_hunk_header(line) {
                let (ol, nl, os, ns) = (h.old_lines, h.new_lines, h.old_start, h.new_start);
                hunk = Some((h, ol, nl, os, ns));
            }
        } else if let Some(p) = line.strip_prefix("--- ") {
            if p.trim() != "/dev/null" {
                f.old_path = Some(strip_prefix_path(p, "a/"));
            }
        } else if let Some(p) = line.strip_prefix("+++ ") {
            if p.trim() == "/dev/null" {
                f.status = FileStatus::Deleted;
                if let Some(old) = f.old_path.clone() {
                    f.path = old;
                }
            } else {
                f.path = strip_prefix_path(p, "b/");
            }
        } else if line.starts_with("new file mode") {
            f.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode") {
            f.status = FileStatus::Deleted;
        } else if let Some(p) = line.strip_prefix("rename from ") {
            f.status = FileStatus::Renamed;
            f.old_path = Some(unquote_c(p));
        } else if let Some(p) = line.strip_prefix("rename to ") {
            f.path = unquote_c(p);
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            f.binary = true;
        } else if let Some(m) = line.strip_prefix("old mode ") {
            f.mode_change = Some(format!("{m} →"));
        } else if let Some(m) = line.strip_prefix("new mode ") {
            f.mode_change = Some(format!("{} {m}", f.mode_change.take().unwrap_or_default()).trim().to_string());
        }
    }
    close_file(&mut set, &mut cur, &mut hunk);
    // Modified files whose old_path equals path are not renames; drop the redundant field.
    for f in &mut set.files {
        if f.status != FileStatus::Renamed && f.old_path.as_deref() == Some(f.path.as_str()) {
            f.old_path = None;
        }
        if f.status == FileStatus::Added {
            f.old_path = None;
        }
    }
    set
}

/// Diff of the worktree (committed + staged + unstaged + untracked) against `base_sha`.
/// Untracked files are marked intent-to-add first; that only touches this worktree's own index.
pub fn get_diff(worktree: &Path, base_sha: &str) -> GitResult<DiffSet> {
    if base_sha.is_empty() || base_sha.starts_with('-') {
        return Err(GitError::Invalid("invalid base revision".into()));
    }
    let _ = run_git_raw(worktree, &["add", "--intent-to-add", "--all"], DEFAULT_TIMEOUT, 1024);
    let out = run_git_raw(
        worktree,
        &["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--find-renames", "--unified=3", "--src-prefix=a/", "--dst-prefix=b/", base_sha, "--"],
        DEFAULT_TIMEOUT,
        MAX_DIFF_BYTES,
    )?;
    if out.code != 0 {
        return Err(GitError::Failed { cmd: "diff".into(), code: out.code, stderr: out.stderr });
    }
    let mut set = parse_unified_diff(&out.stdout_string());
    set.truncated = out.truncated;
    Ok(set)
}

/// Short `--stat` style text for commit summaries / agent feedback.
pub fn diff_stat(worktree: &Path, base_sha: &str) -> GitResult<String> {
    git(worktree, &["diff", "--stat", "--no-color", base_sha, "--"])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
index 111..222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,4 @@ fn main
 line one
-old two
-- starts with two dashes (deleted)
+new two
+new three
 line four
\\ No newline at end of file
diff --git a/new file.txt b/new file.txt
new file mode 100644
index 000..333
--- /dev/null
+++ b/new file.txt
@@ -0,0 +1,2 @@
+hello
+world
diff --git a/gone.md b/gone.md
deleted file mode 100644
index 444..000
--- a/gone.md
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old.rs b/renamed.rs
similarity index 90%
rename from old.rs
rename to renamed.rs
index 555..666 100644
--- a/old.rs
+++ b/renamed.rs
@@ -3 +3 @@
-a
+b
diff --git a/img.png b/img.png
index 777..888 100644
Binary files a/img.png and b/img.png differ
";

    #[test]
    fn parses_files_hunks_numbers_and_stats() {
        let d = parse_unified_diff(SAMPLE);
        assert_eq!(d.files.len(), 5);
        assert_eq!((d.additions, d.deletions), (5, 4));

        let f = &d.files[0];
        assert_eq!((f.path.as_str(), f.status, f.additions, f.deletions), ("src/lib.rs", FileStatus::Modified, 2, 2));
        assert_eq!(f.old_path, None);
        let h = &f.hunks[0];
        assert_eq!((h.old_start, h.old_lines, h.new_start, h.new_lines, h.section.as_str()), (1, 4, 1, 4, "fn main"));
        let kinds: Vec<_> = h.lines.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [LineKind::Ctx, LineKind::Del, LineKind::Del, LineKind::Add, LineKind::Add, LineKind::Ctx]);
        assert_eq!(h.lines[2].text, "- starts with two dashes (deleted)", "a `-- ` content line stays a deletion");
        assert_eq!((h.lines[0].old_no, h.lines[0].new_no), (Some(1), Some(1)));
        assert_eq!((h.lines[1].old_no, h.lines[1].new_no), (Some(2), None));
        assert_eq!((h.lines[3].old_no, h.lines[3].new_no), (None, Some(2)));
        assert_eq!((h.lines[5].old_no, h.lines[5].new_no), (Some(4), Some(4)));
        assert!(h.lines[5].no_newline);

        assert_eq!((d.files[1].path.as_str(), d.files[1].status, d.files[1].additions), ("new file.txt", FileStatus::Added, 2));
        assert_eq!((d.files[2].path.as_str(), d.files[2].status, d.files[2].deletions), ("gone.md", FileStatus::Deleted, 1));
        assert_eq!((d.files[3].path.as_str(), d.files[3].old_path.as_deref(), d.files[3].status), ("renamed.rs", Some("old.rs"), FileStatus::Renamed));
        assert!(d.files[4].binary && d.files[4].hunks.is_empty());
        assert_eq!(d.files[4].path, "img.png");
    }

    #[test]
    fn handles_crlf_empty_input_and_garbage() {
        assert!(parse_unified_diff("").files.is_empty());
        assert!(parse_unified_diff("not a diff\nat all").files.is_empty());
        let crlf = "diff --git a/x b/x\r\n--- a/x\r\n+++ b/x\r\n@@ -1 +1 @@\r\n-a\r\n+b\r\n";
        let d = parse_unified_diff(crlf);
        assert_eq!(d.files[0].hunks[0].lines[0].text, "a");
        assert_eq!(d.files[0].hunks[0].lines[1].text, "b");
    }

    #[test]
    fn unquotes_git_c_style_names() {
        assert_eq!(unquote_c("\"a\\tb\""), "a\tb");
        assert_eq!(unquote_c("\"caf\\303\\251.txt\""), "café.txt");
        assert_eq!(unquote_c("plain"), "plain");
        assert_eq!(unquote_c("\"q\\\"uote\\\\\""), "q\"uote\\");
    }

    #[test]
    fn mode_only_change_uses_the_header_path() {
        let d = parse_unified_diff("diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n");
        assert_eq!(d.files[0].path, "run.sh");
        assert_eq!(d.files[0].mode_change.as_deref(), Some("100644 → 100755"));
    }

    #[test]
    fn huge_hunks_are_truncated_but_still_counted() {
        let mut s = String::from("diff --git a/big b/big\n--- a/big\n+++ b/big\n@@ -0,0 +1,5000 @@\n");
        for i in 0..5000 {
            s.push_str(&format!("+line {i}\n"));
        }
        let d = parse_unified_diff(&s);
        assert_eq!(d.files[0].additions, 5000);
        assert_eq!(d.files[0].hunks[0].lines.len(), MAX_LINES_PER_FILE);
        assert!(d.files[0].truncated);
    }
}
