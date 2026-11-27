//! Worktree lifecycle. Every agent task gets `<repo>-wt-issue-<N>` next to the repo on branch
//! `conduit/issue-<N>`. `git worktree add` only writes under `.git/worktrees` and creates a new directory,
//! so the user's main working tree and index are never touched. Commits are refused on any branch that is
//! not `conduit/*`, and removal only ever targets a registered, non-main, correctly named worktree.

use super::cli::{git, git_probe, git_timeout, GitError, GitResult};
use crate::scope::display_path;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BRANCH_PREFIX: &str = "conduit/";

pub fn branch_for(issue: u64) -> String {
    format!("{BRANCH_PREFIX}issue-{issue}")
}

/// Sibling folder: `~/dev/conduit` -> `~/dev/conduit-wt-issue-42`.
pub fn worktree_path_for(repo: &Path, issue: u64) -> GitResult<PathBuf> {
    let name = repo.file_name().ok_or_else(|| GitError::Invalid("repository path has no folder name".into()))?;
    let parent = repo.parent().ok_or_else(|| GitError::Invalid("repository has no parent folder".into()))?;
    Ok(parent.join(format!("{}-wt-issue-{issue}", name.to_string_lossy())))
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub path: String,
    pub branch: String,
    pub base_branch: String,
    pub base_sha: String,
    pub issue: u64,
    /// false when an existing worktree for this issue was reused.
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeEntry {
    pub path: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}

pub fn parse_worktree_list(raw: &str) -> Vec<WorktreeEntry> {
    let mut out = Vec::new();
    let mut cur: Option<WorktreeEntry> = None;
    for line in raw.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            out.extend(cur.take());
            continue;
        }
        if let Some(p) = line.strip_prefix("worktree ") {
            out.extend(cur.take());
            cur = Some(WorktreeEntry { path: p.to_string(), head: None, branch: None, detached: false, locked: false, prunable: false });
        } else if let Some(e) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                e.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                e.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "detached" {
                e.detached = true;
            } else if line.starts_with("locked") {
                e.locked = true;
            } else if line.starts_with("prunable") {
                e.prunable = true;
            }
        }
    }
    out
}

pub fn list_worktrees(repo: &Path) -> GitResult<Vec<WorktreeEntry>> {
    Ok(parse_worktree_list(&git(repo, &["worktree", "list", "--porcelain"])?))
}

fn same_path(a: &str, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => Path::new(a) == b,
    }
}

/// Best base branch for a repo whose stored default may be wrong (`main` vs `master`, or a fresh repo).
pub fn detect_default_branch(repo: &Path) -> GitResult<String> {
    if let Ok(r) = git(repo, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        if let Some(b) = r.strip_prefix("origin/") {
            return Ok(b.to_string());
        }
    }
    for cand in ["main", "master"] {
        if git_probe(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{cand}")])? {
            return Ok(cand.to_string());
        }
    }
    git(repo, &["symbolic-ref", "--short", "HEAD"])
}

pub fn create_worktree(repo: &Path, issue: u64, base: &str) -> GitResult<Worktree> {
    if issue == 0 {
        return Err(GitError::Invalid("issue number must be 1 or more".into()));
    }
    if base.is_empty() || base.starts_with('-') || base.contains(char::is_whitespace) {
        return Err(GitError::Invalid(format!("invalid base branch `{base}`")));
    }
    let canon_repo = std::fs::canonicalize(repo).map_err(|e| GitError::Io(format!("{}: {e}", repo.display())))?;
    let toplevel = git(&canon_repo, &["rev-parse", "--show-toplevel"])
        .map_err(|_| GitError::Invalid(format!("{} is not a git repository", display_path(&canon_repo))))?;
    if !same_path(&toplevel, &canon_repo) {
        return Err(GitError::Invalid(format!(
            "the workspace folder must be the root of its git repository (git says the root is {toplevel})"
        )));
    }
    let base_sha = git(&canon_repo, &["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")])
        .map_err(|_| GitError::Invalid(format!("base branch `{base}` does not exist in this repository (does it have a first commit?)")))?;

    let branch = branch_for(issue);
    let path = worktree_path_for(&canon_repo, issue)?;
    let path_str = display_path(&path);

    let existing = list_worktrees(&canon_repo)?;
    if let Some(e) = existing.iter().find(|e| same_path(&e.path, &path)) {
        if e.branch.as_deref() == Some(branch.as_str()) {
            let merge_base = git(&path, &["merge-base", &base_sha, "HEAD"]).unwrap_or(base_sha.clone());
            return Ok(Worktree { path: path_str, branch, base_branch: base.into(), base_sha: merge_base, issue, created: false });
        }
        return Err(GitError::Invalid(format!("{path_str} is already a worktree for a different branch")));
    }
    if path.exists() {
        return Err(GitError::Invalid(format!("{path_str} already exists and is not a git worktree of this repository; move or delete it first")));
    }

    let branch_exists = git_probe(&canon_repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")])?;
    let slow = Duration::from_secs(600); // a first checkout of a large repo can be slow
    if branch_exists {
        git_timeout(&canon_repo, &["worktree", "add", &path_str, &branch], slow)?;
    } else {
        git_timeout(&canon_repo, &["worktree", "add", "-b", &branch, &path_str, &base_sha], slow)?;
    }
    let merge_base = git(&path, &["merge-base", &base_sha, "HEAD"]).unwrap_or(base_sha.clone());
    Ok(Worktree { path: path_str, branch, base_branch: base.into(), base_sha: merge_base, issue, created: true })
}

fn looks_like_conduit_worktree(path: &str) -> bool {
    Path::new(path).file_name().map(|n| n.to_string_lossy().contains("-wt-issue-")).unwrap_or(false)
}

fn is_transient_removal_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("permission denied") || m.contains("being used by another process") || m.contains("directory not empty") || m.contains("device or resource busy") || m.contains("unable to access") || m.contains("failed to delete")
}

fn clear_readonly_and_remove(dir: &Path) -> std::io::Result<()> {
    fn clear(p: &Path) {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                if let Ok(md) = std::fs::symlink_metadata(&path) {
                    if md.is_dir() && !md.file_type().is_symlink() {
                        clear(&path);
                    }
                    let mut perm = md.permissions();
                    if perm.readonly() {
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        let _ = std::fs::set_permissions(&path, perm);
                    }
                }
            }
        }
    }
    clear(dir);
    std::fs::remove_dir_all(dir)
}

/// Removes a Conduit worktree. `force` discards uncommitted work. Retries when Windows reports the folder
/// busy (antivirus, an indexer, a lingering `cargo` process), then falls back to clearing read-only bits.
pub fn cleanup_worktree(repo: &Path, worktree: &Path, force: bool, delete_branch: bool) -> GitResult<()> {
    let canon_repo = std::fs::canonicalize(repo).map_err(|e| GitError::Io(e.to_string()))?;
    let entries = list_worktrees(&canon_repo)?;
    let main_path = entries.first().map(|e| e.path.clone()).unwrap_or_default();
    let Some(entry) = entries.iter().find(|e| same_path(&e.path, worktree)) else {
        return Err(GitError::Invalid(format!("{} is not a registered worktree of this repository", worktree.display())));
    };
    if same_path(&main_path, worktree) || !looks_like_conduit_worktree(&entry.path) {
        return Err(GitError::Invalid("refusing to remove the main working tree or a worktree Conduit did not create".into()));
    }
    let branch = entry.branch.clone();
    let path_str = display_path(worktree);

    let mut last_err = String::new();
    let mut removed = false;
    for attempt in 0..5 {
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
            args.push("--force"); // twice also removes a locked worktree
        }
        args.push(&path_str);
        match git_timeout(&canon_repo, &args, Duration::from_secs(120)) {
            Ok(_) => {
                removed = true;
                break;
            }
            Err(GitError::Failed { stderr, .. }) if is_transient_removal_error(&stderr) && attempt < 4 => {
                last_err = stderr;
                std::thread::sleep(Duration::from_millis(400 * (attempt + 1) as u64));
            }
            Err(GitError::Failed { stderr, .. }) if force && is_transient_removal_error(&stderr) => {
                last_err = stderr;
                break;
            }
            Err(e) => return Err(e),
        }
    }
    if !removed {
        // Only reached with force: git could not delete files; clear read-only attributes and retry by hand.
        clear_readonly_and_remove(worktree).map_err(|e| GitError::Io(format!("could not remove {path_str}: {e} (git said: {last_err}). Close anything using that folder and try again")))?;
        let _ = git(&canon_repo, &["worktree", "prune"]);
    }
    if delete_branch {
        if let Some(b) = branch.filter(|b| b.starts_with(BRANCH_PREFIX)) {
            git(&canon_repo, &["branch", "-D", &b])?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CommitInfo {
    pub sha: String,
    pub short_sha: String,
    pub branch: String,
    pub summary: String,
}

/// Stages everything in the worktree and commits. Refuses outside `conduit/*` branches, so a mistaken path
/// can never put a commit on `main`. GPG signing is turned off for this commit because a passphrase prompt
/// would hang an unattended run.
pub fn commit_all(worktree: &Path, message: &str) -> GitResult<CommitInfo> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err(GitError::Invalid("commit message is empty".into()));
    }
    if msg.len() > 20_000 {
        return Err(GitError::Invalid("commit message is too long".into()));
    }
    let branch = git(worktree, &["symbolic-ref", "--short", "HEAD"]).map_err(|_| GitError::Invalid("HEAD is detached; refusing to commit".into()))?;
    if !branch.starts_with(BRANCH_PREFIX) {
        return Err(GitError::Invalid(format!("refusing to commit on `{branch}`: Conduit only commits on {BRANCH_PREFIX}* branches")));
    }
    git(worktree, &["add", "-A"])?;
    if !git_probe(worktree, &["diff", "--cached", "--quiet"]).map(|clean| !clean)? {
        return Err(GitError::Invalid("nothing to commit".into()));
    }
    let cfg = |k: &str| git(worktree, &["config", "--get", k]).unwrap_or_default();
    let (name, email) = (cfg("user.name"), cfg("user.email"));
    let mut args: Vec<&str> = vec!["-c", "commit.gpgsign=false"];
    if name.is_empty() {
        args.extend(["-c", "user.name=Conduit"]);
    }
    if email.is_empty() {
        args.extend(["-c", "user.email=conduit@localhost"]);
    }
    args.extend(["commit", "--quiet", "-m", msg]);
    git_timeout(worktree, &args, Duration::from_secs(300))?;
    let sha = git(worktree, &["rev-parse", "HEAD"])?;
    let short_sha = sha.chars().take(8).collect();
    Ok(CommitInfo { sha, short_sha, branch, summary: msg.lines().next().unwrap_or("").to_string() })
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use std::process::Command;

    pub fn sh_git(dir: &Path, args: &[&str]) {
        let o = Command::new("git").args(args).current_dir(dir).output().expect("git must be installed to run these tests");
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    /// A repo `<tmp>/<unique>/repo` with one commit on `main`; returns (container, repo).
    pub fn temp_repo() -> (PathBuf, PathBuf) {
        let container = std::env::temp_dir().join(format!("conduit-git-{}", uuid::Uuid::new_v4()));
        let repo = container.join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        sh_git(&repo, &["init", "-q", "-b", "main"]);
        sh_git(&repo, &["config", "user.email", "test@example.com"]);
        sh_git(&repo, &["config", "user.name", "Test"]);
        sh_git(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(repo.join("README.md"), "# demo\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        sh_git(&repo, &["add", "-A"]);
        sh_git(&repo, &["commit", "-q", "-m", "initial"]);
        (container, repo)
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;
    use crate::git::{diff::get_diff, diff::FileStatus, status::status};

    #[test]
    fn parses_porcelain_worktree_list() {
        let raw = "worktree /home/me/conduit\nHEAD aaa\nbranch refs/heads/main\n\nworktree /home/me/conduit-wt-issue-3\nHEAD bbb\nbranch refs/heads/conduit/issue-3\nlocked reason\n\nworktree /tmp/x\nHEAD ccc\ndetached\nprunable gitdir file points to non-existent location\n";
        let l = parse_worktree_list(raw);
        assert_eq!(l.len(), 3);
        assert_eq!(l[1].branch.as_deref(), Some("conduit/issue-3"));
        assert!(l[1].locked && !l[1].prunable && l[2].detached && l[2].prunable);
    }

    #[test]
    fn names_are_sibling_folders_and_conduit_branches() {
        assert_eq!(branch_for(42), "conduit/issue-42");
        let p = worktree_path_for(Path::new("/home/me/dev/conduit"), 42).unwrap();
        assert_eq!(p, Path::new("/home/me/dev/conduit-wt-issue-42"));
    }

    #[test]
    fn full_lifecycle_never_touches_the_main_tree() {
        let (container, repo) = temp_repo();
        let main_head_before = git(&repo, &["rev-parse", "HEAD"]).unwrap();

        assert_eq!(detect_default_branch(&repo).unwrap(), "main");
        let wt = create_worktree(&repo, 42, "main").unwrap();
        assert!(wt.created && wt.branch == "conduit/issue-42");
        let wt_path = PathBuf::from(&wt.path);
        assert!(wt_path.join("src/main.rs").exists());
        assert_eq!(wt_path.parent().unwrap(), std::fs::canonicalize(&container).unwrap(), "sibling of the repo");

        // Idempotent: asking again resumes the same worktree.
        let again = create_worktree(&repo, 42, "main").unwrap();
        assert!(!again.created && again.path == wt.path && again.base_sha == wt.base_sha);

        // Edit inside the worktree: modify, add (nested), delete.
        std::fs::write(wt_path.join("src/main.rs"), "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
        std::fs::create_dir_all(wt_path.join("src/new")).unwrap();
        std::fs::write(wt_path.join("src/new/mod.rs"), "pub fn f() {}\n").unwrap();
        std::fs::remove_file(wt_path.join("README.md")).unwrap();

        let st = status(&wt_path).unwrap();
        assert_eq!(st.branch.as_deref(), Some("conduit/issue-42"));
        assert!(!st.clean && st.entries.len() >= 3);

        let diff = get_diff(&wt_path, &wt.base_sha).unwrap();
        let by = |p: &str| diff.files.iter().find(|f| f.path == p).unwrap_or_else(|| panic!("{p} missing in {:?}", diff.files.iter().map(|f| &f.path).collect::<Vec<_>>()));
        assert_eq!(by("src/main.rs").status, FileStatus::Modified);
        assert_eq!(by("src/new/mod.rs").status, FileStatus::Added, "untracked files appear in the diff");
        assert_eq!(by("README.md").status, FileStatus::Deleted);
        assert_eq!((by("src/main.rs").additions, by("src/main.rs").deletions), (3, 1));

        // The user's main tree: untouched files, untouched HEAD, no stray changes.
        assert_eq!(std::fs::read_to_string(repo.join("src/main.rs")).unwrap(), "fn main() {}\n");
        assert!(repo.join("README.md").exists());
        assert!(!repo.join("src/new").exists());
        assert!(status(&repo).unwrap().clean, "main working tree must stay clean");
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]).unwrap(), main_head_before);

        // Commit lands on the issue branch only.
        let c = commit_all(&wt_path, "Fix #42: greet\n\nbody").unwrap();
        assert_eq!((c.branch.as_str(), c.summary.as_str()), ("conduit/issue-42", "Fix #42: greet"));
        assert_eq!(git(&repo, &["rev-parse", "main"]).unwrap(), main_head_before, "main did not move");
        assert!(status(&wt_path).unwrap().clean);
        assert!(commit_all(&wt_path, "again").unwrap_err().to_string().contains("nothing to commit"));
        let after = get_diff(&wt_path, &wt.base_sha).unwrap();
        assert_eq!(after.files.len(), 3, "committed changes still show against the base");

        // Cleanup: refuses the main tree, removes the worktree, keeps the branch unless asked.
        assert!(cleanup_worktree(&repo, &repo, true, false).is_err());
        cleanup_worktree(&repo, &wt_path, false, false).unwrap();
        assert!(!wt_path.exists());
        assert!(git_probe(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/conduit/issue-42"]).unwrap(), "branch kept");
        // Recreating attaches to the surviving branch, work included.
        let wt2 = create_worktree(&repo, 42, "main").unwrap();
        assert!(wt2.created && PathBuf::from(&wt2.path).join("src/new/mod.rs").exists());
        cleanup_worktree(&repo, Path::new(&wt2.path), false, true).unwrap();
        assert!(!git_probe(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/conduit/issue-42"]).unwrap(), "branch deleted on request");
        std::fs::remove_dir_all(container).ok();
    }

    #[test]
    fn cleanup_requires_force_for_dirty_worktrees_and_never_removes_foreign_ones() {
        let (container, repo) = temp_repo();
        let wt = create_worktree(&repo, 7, "main").unwrap();
        let p = PathBuf::from(&wt.path);
        std::fs::write(p.join("scratch.txt"), "unsaved").unwrap();
        assert!(cleanup_worktree(&repo, &p, false, false).is_err(), "dirty worktree needs force");
        assert!(p.exists());
        cleanup_worktree(&repo, &p, true, true).unwrap();
        assert!(!p.exists());

        // A worktree Conduit did not create (name lacks -wt-issue-) is off limits.
        let other = container.join("handmade");
        sh_git(&repo, &["worktree", "add", "-q", "-b", "manual", other.to_str().unwrap()]);
        assert!(cleanup_worktree(&repo, &other, true, false).unwrap_err().to_string().contains("refusing"));
        // Unregistered directories too.
        std::fs::create_dir_all(container.join("random-dir")).unwrap();
        assert!(cleanup_worktree(&repo, &container.join("random-dir"), true, false).is_err());
        assert!(container.join("random-dir").exists());
        std::fs::remove_dir_all(container).ok();
    }

    #[test]
    fn rejects_bad_inputs_and_non_repo_roots() {
        let (container, repo) = temp_repo();
        assert!(create_worktree(&repo, 0, "main").is_err());
        assert!(create_worktree(&repo, 1, "--upload-pack=evil").is_err());
        assert!(create_worktree(&repo, 1, "no-such-branch").unwrap_err().to_string().contains("does not exist"));
        // A subfolder of a repo is not a valid workspace root.
        assert!(create_worktree(&repo.join("src"), 1, "main").unwrap_err().to_string().contains("root of its git repository"));
        // Not a repo at all.
        let plain = container.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(create_worktree(&plain, 1, "main").unwrap_err().to_string().contains("not a git repository"));
        // A path squatted by a normal folder.
        std::fs::create_dir_all(container.join("repo-wt-issue-9")).unwrap();
        assert!(create_worktree(&repo, 9, "main").unwrap_err().to_string().contains("already exists"));
        std::fs::remove_dir_all(container).ok();
    }

    #[test]
    fn commit_refuses_non_conduit_branches() {
        let (container, repo) = temp_repo();
        std::fs::write(repo.join("x.txt"), "x").unwrap();
        let err = commit_all(&repo, "sneaky").unwrap_err().to_string();
        assert!(err.contains("refusing to commit on `main`"), "{err}");
        assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"]).unwrap(), "1");
        std::fs::remove_dir_all(container).ok();
    }
}
