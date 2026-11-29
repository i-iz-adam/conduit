//! Pushing a `conduit/*` branch to GitHub with a personal access token, on every OS.
//!
//! The token must never be put where it can leak:
//! * not in argv (visible to every process of the user, and to crash reports),
//! * not in the remote URL (it would be stored in `.git/config` and echoed in git's error messages),
//! * not in a file.
//!
//! So the push goes to an explicit, credential-free `https://<host>/<owner>/<repo>.git`, and the token travels as a
//! URL-scoped `http.extraHeader` handed to git through `GIT_CONFIG_COUNT/KEY_n/VALUE_n` environment variables (git
//! 2.31+). The header is only sent to that host. Credential helpers are switched off for the call, so a Git Credential
//! Manager window can never pop up in the middle of an unattended run.

use super::cli::{git, run_git_raw_env, GitError, GitResult};
use super::worktree::BRANCH_PREFIX;
use std::path::Path;
use std::time::Duration;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 (RFC 4648, padded). Hand-rolled to keep the dependency list unchanged.
pub fn base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The credential-free git URL of a repository, from the API base the connection uses.
/// `https://api.github.com` -> `https://github.com/o/r.git`; GitHub Enterprise Server `https://ghe.corp/api/v3` ->
/// `https://ghe.corp/o/r.git`; data-residency `https://api.acme.ghe.com` -> `https://acme.ghe.com/o/r.git`.
pub fn remote_url(api_base: &str, owner: &str, name: &str) -> Result<String, String> {
    let u = url::Url::parse(api_base).map_err(|e| format!("bad API base URL: {e}"))?;
    let host = u.host_str().ok_or("the API base URL has no host")?;
    let git_host = match host.strip_prefix("api.") {
        Some(rest) => rest.to_string(),
        None => host.to_string(),
    };
    let hostport = match u.port() {
        Some(p) => format!("{git_host}:{p}"),
        None => git_host,
    };
    if !u.username().is_empty() || u.password().is_some() {
        return Err("the API base URL must not contain credentials".into());
    }
    Ok(format!("{}://{hostport}/{owner}/{name}.git", u.scheme()))
}

/// Environment that makes git send `Authorization: Basic ...` to this URL's host only, and consult no credential helper.
pub fn auth_env(remote_url: &str, token: &str) -> Vec<(String, String)> {
    let prefix = match url::Url::parse(remote_url) {
        Ok(u) => format!("{}://{}/", u.scheme(), u.host_str().map(|h| match u.port() { Some(p) => format!("{h}:{p}"), None => h.to_string() }).unwrap_or_default()),
        Err(_) => remote_url.to_string(),
    };
    let header = format!("Authorization: Basic {}", base64(format!("x-access-token:{token}").as_bytes()));
    vec![
        ("GIT_CONFIG_COUNT".into(), "2".into()),
        ("GIT_CONFIG_KEY_0".into(), format!("http.{prefix}.extraHeader")),
        ("GIT_CONFIG_VALUE_0".into(), header),
        ("GIT_CONFIG_KEY_1".into(), "credential.helper".into()),
        ("GIT_CONFIG_VALUE_1".into(), String::new()),
    ]
}

fn branch_ok(b: &str) -> bool {
    b.starts_with(BRANCH_PREFIX)
        && b.len() <= 200
        && !b.contains("..")
        && !b.ends_with('/')
        && !b.ends_with(".lock")
        && b.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pushed {
    pub branch: String,
    pub sha: String,
}

/// Turns git's stderr into a sentence the person can act on. The text is redacted and bounded.
pub fn explain_push_failure(stderr: &str) -> String {
    let s = crate::index::redact::redact(stderr).into_owned();
    let l = s.to_lowercase();
    let first: String = s.lines().rev().find(|x| !x.trim().is_empty()).unwrap_or("").chars().take(300).collect();
    if l.contains("non-fast-forward") || l.contains("fetch first") || l.contains("[rejected]") {
        "the remote branch has commits this worktree does not have (someone pushed to it). Conduit never force-pushes: fetch or rebase it yourself, then retry.".into()
    } else if l.contains("authentication failed") || l.contains("invalid username or password") || l.contains("could not read username") || l.contains("http 401") || l.contains("error: 401") {
        format!("GitHub rejected the token for git over HTTPS. Replace it in Connections. ({first})")
    } else if l.contains("403") || (l.contains("permission to") && l.contains("denied")) {
        format!("the token may not write to this repository. A classic token needs the `repo` scope; a fine-grained token needs Contents: read and write. ({first})")
    } else if l.contains("protected branch") || l.contains("gh006") {
        format!("the branch is protected on GitHub. ({first})")
    } else {
        format!("git push failed: {first}")
    }
}

/// Pushes the branch checked out in `worktree` (and only that one, only if it is a `conduit/*` branch) to `remote_url`.
/// Never forces, never sets an upstream, never touches remotes configured in the repository.
pub fn push_branch(worktree: &Path, remote_url: &str, token: Option<&str>) -> GitResult<Pushed> {
    let branch = git(worktree, &["symbolic-ref", "--short", "HEAD"]).map_err(|_| GitError::Invalid("HEAD is detached; refusing to push".into()))?;
    if !branch_ok(&branch) {
        return Err(GitError::Invalid(format!("refusing to push `{branch}`: Conduit only pushes {BRANCH_PREFIX}* branches")));
    }
    if remote_url.contains('@') && remote_url.contains("://") && url::Url::parse(remote_url).map(|u| !u.username().is_empty() || u.password().is_some()).unwrap_or(true) {
        return Err(GitError::Invalid("the remote URL must not contain credentials".into()));
    }
    let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
    let env = token.map(|t| auth_env(remote_url, t)).unwrap_or_default();
    let o = run_git_raw_env(worktree, &["push", "--no-verify", remote_url, &refspec], &env, Duration::from_secs(300), 64 * 1024)?;
    if o.code != 0 {
        return Err(GitError::Invalid(explain_push_failure(&o.stderr)));
    }
    let sha = git(worktree, &["rev-parse", "HEAD"])?;
    Ok(Pushed { branch, sha })
}

/// Updates `refs/remotes/origin/<branch>` from the remote so a new worktree starts from what is on GitHub, not from a
/// local branch that is days behind. Only a remote-tracking ref is written (never a local branch, never the working
/// tree). Returns the ref name (`origin/main`).
pub fn fetch_branch(repo: &Path, remote_url: &str, token: Option<&str>, branch: &str) -> GitResult<String> {
    if branch.is_empty() || branch.starts_with('-') || branch.contains("..") || !branch.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.')) {
        return Err(GitError::Invalid(format!("invalid branch name `{branch}`")));
    }
    let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
    let env = token.map(|t| auth_env(remote_url, t)).unwrap_or_default();
    let o = run_git_raw_env(repo, &["fetch", "--no-tags", "--quiet", remote_url, &refspec], &env, Duration::from_secs(300), 64 * 1024)?;
    if o.code != 0 {
        return Err(GitError::Invalid(explain_push_failure(&o.stderr)));
    }
    Ok(format!("origin/{branch}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::worktree::testutil::{sh_git, temp_repo};
    use crate::git::worktree::{commit_all, create_worktree};

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
        }
        assert_eq!(base64(b"x-access-token:ghp_abc"), "eC1hY2Nlc3MtdG9rZW46Z2hwX2FiYw==");
    }

    #[test]
    fn remote_urls_follow_the_api_base_and_never_carry_credentials() {
        assert_eq!(remote_url("https://api.github.com", "me", "conduit").unwrap(), "https://github.com/me/conduit.git");
        assert_eq!(remote_url("https://ghe.corp/api/v3", "o", "r").unwrap(), "https://ghe.corp/o/r.git");
        assert_eq!(remote_url("https://api.acme.ghe.com", "o", "r").unwrap(), "https://acme.ghe.com/o/r.git");
        assert_eq!(remote_url("http://127.0.0.1:8123", "o", "r").unwrap(), "http://127.0.0.1:8123/o/r.git");
        assert!(remote_url("https://user:pw@api.github.com", "o", "r").is_err());
        assert!(remote_url("not a url", "o", "r").is_err());
    }

    #[test]
    fn the_token_is_only_in_environment_values_scoped_to_the_host() {
        let env = auth_env("https://github.com/me/conduit.git", "ghp_SECRET123");
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(get("GIT_CONFIG_COUNT"), "2");
        assert_eq!(get("GIT_CONFIG_KEY_0"), "http.https://github.com/.extraHeader");
        assert!(get("GIT_CONFIG_VALUE_0").starts_with("Authorization: Basic "));
        assert!(!get("GIT_CONFIG_VALUE_0").contains("ghp_SECRET123"), "base64, not plain text");
        assert_eq!((get("GIT_CONFIG_KEY_1").as_str(), get("GIT_CONFIG_VALUE_1").as_str()), ("credential.helper", ""));
        assert!(env.iter().all(|(k, _)| !k.contains("SECRET")));
    }

    #[test]
    fn push_failures_are_explained_and_redacted() {
        assert!(explain_push_failure(" ! [rejected]  a -> a (non-fast-forward)").contains("never force-pushes"));
        assert!(explain_push_failure("fatal: Authentication failed for 'https://github.com/x/y.git/'").contains("Replace it in Connections"));
        assert!(explain_push_failure("remote: Permission to x/y.git denied to z.\nfatal: unable to access: The requested URL returned error: 403").contains("Contents"));
        let leaked = explain_push_failure("fatal: weird ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD happened");
        assert!(!leaked.contains("ghp_abcdefghijklmnopqrstuvwxyz"), "{leaked}");
    }

    #[test]
    fn fetch_updates_only_the_remote_tracking_ref() {
        let (container, repo) = temp_repo();
        let bare = container.join("remote.git");
        sh_git(&container, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        sh_git(&repo, &["push", "-q", bare.to_str().unwrap(), "main"]);
        let r = fetch_branch(&repo, bare.to_str().unwrap(), None, "main").unwrap();
        assert_eq!(r, "origin/main");
        assert_eq!(git(&repo, &["rev-parse", "origin/main"]).unwrap(), git(&repo, &["rev-parse", "main"]).unwrap());
        assert!(fetch_branch(&repo, bare.to_str().unwrap(), None, "--upload-pack=x").is_err());
        assert!(fetch_branch(&repo, bare.to_str().unwrap(), None, "nope").is_err());
        std::fs::remove_dir_all(container).ok();
    }

    #[test]
    fn pushes_only_conduit_branches_to_a_bare_remote_and_never_forces() {
        let (container, repo) = temp_repo();
        let bare = container.join("remote.git");
        sh_git(&container, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        let url = bare.to_str().unwrap().to_string();

        // The main working tree is on `main`: refused.
        let e = push_branch(&repo, &url, None).unwrap_err().to_string();
        assert!(e.contains("only pushes conduit/"), "{e}");

        let wt = create_worktree(&repo, 9, "main").unwrap();
        let wtp = std::path::PathBuf::from(&wt.path);
        std::fs::write(wtp.join("feature.txt"), "hello\n").unwrap();
        let c = commit_all(&wtp, "Add feature").unwrap();
        let pushed = push_branch(&wtp, &url, None).unwrap();
        assert_eq!((pushed.branch.as_str(), pushed.sha.as_str()), ("conduit/issue-9", c.sha.as_str()));
        let remote_head = git(&bare, &["rev-parse", "refs/heads/conduit/issue-9"]).unwrap();
        assert_eq!(remote_head, c.sha);
        // Pushing again is a no-op, not an error (idempotent resume).
        assert_eq!(push_branch(&wtp, &url, None).unwrap().sha, c.sha);

        // Someone else moves the remote branch: our push is rejected, never forced.
        let other = container.join("other");
        sh_git(&container, &["clone", "-q", &url, other.to_str().unwrap()]);
        sh_git(&other, &["config", "user.email", "o@example.com"]);
        sh_git(&other, &["config", "user.name", "O"]);
        sh_git(&other, &["checkout", "-q", "conduit/issue-9"]);
        std::fs::write(other.join("theirs.txt"), "x\n").unwrap();
        sh_git(&other, &["add", "-A"]);
        sh_git(&other, &["commit", "-q", "-m", "theirs"]);
        sh_git(&other, &["push", "-q", "origin", "conduit/issue-9"]);
        std::fs::write(wtp.join("mine.txt"), "y\n").unwrap();
        commit_all(&wtp, "Mine").unwrap();
        let e = push_branch(&wtp, &url, None).unwrap_err().to_string();
        assert!(e.contains("never force-pushes"), "{e}");

        // Credentials in the URL are refused outright.
        assert!(push_branch(&wtp, "https://me:tok@github.com/o/r.git", Some("tok")).unwrap_err().to_string().contains("credentials"));
        std::fs::remove_dir_all(container).ok();
    }
}
