//! Thin, blocking wrapper around the `git` CLI. Always argv (never a shell), never an interactive prompt,
//! never a console window on Windows, always a timeout. Async callers wrap these in `spawn_blocking`.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git was not found on PATH; install Git for Windows (https://git-scm.com) and restart Conduit")]
    NotInstalled,
    #[error("git {cmd} failed (exit {code}): {stderr}")]
    Failed { cmd: String, code: i32, stderr: String },
    #[error("git {0} timed out")]
    Timeout(String),
    #[error("{0}")]
    Invalid(String),
    #[error("io: {0}")]
    Io(String),
}

pub type GitResult<T> = Result<T, GitError>;

#[derive(Debug)]
pub struct GitOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// stdout was cut at `max_bytes`.
    pub truncated: bool,
}

impl GitOutput {
    pub fn stdout_string(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_STDOUT: usize = 8 * 1024 * 1024;

/// Options that make git predictable for a program rather than a person.
const BASE_ARGS: [&str; 6] = ["-c", "core.longpaths=true", "-c", "core.quotepath=false", "-c", "core.fsmonitor=false"];

fn command(cwd: &Path, args: &[&str], extra_env: &[(String, String)]) -> Command {
    let mut c = Command::new("git");
    c.args(BASE_ARGS).args(args).current_dir(crate::scope::display_path(cwd));
    c.env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0").env("LC_ALL", "C").env("LANGUAGE", "C");
    c.env("GCM_INTERACTIVE", "never").env("GIT_EDITOR", "true").env("GIT_PAGER", "cat");
    c.envs(extra_env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Runs git and returns its output whatever the exit code; only spawn/timeout failures are errors.
pub fn run_git_raw(cwd: &Path, args: &[&str], timeout: Duration, max_bytes: usize) -> GitResult<GitOutput> {
    run_git_raw_env(cwd, args, &[], timeout, max_bytes)
}

/// Like `run_git_raw` with extra environment variables. This is how a credential reaches git without ever being part
/// of argv (visible in the process list) or of a URL (stored in `.git/config`, shown in errors).
pub fn run_git_raw_env(cwd: &Path, args: &[&str], extra_env: &[(String, String)], timeout: Duration, max_bytes: usize) -> GitResult<GitOutput> {
    let label = args.first().copied().unwrap_or("").to_string();
    let mut child = command(cwd, args, extra_env).spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => GitError::NotInstalled,
        _ => GitError::Io(format!("could not start git: {e}")),
    })?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let out_t = std::thread::spawn(move || {
        let (mut buf, mut chunk, mut truncated) = (Vec::new(), [0u8; 16 * 1024], false);
        loop {
            match out.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < max_bytes {
                        let take = n.min(max_bytes - buf.len());
                        buf.extend_from_slice(&chunk[..take]);
                        truncated |= take < n;
                    } else {
                        truncated = true; // keep draining so git never blocks on a full pipe
                    }
                }
            }
        }
        (buf, truncated)
    });
    let err_t = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.by_ref().take(64 * 1024).read_to_end(&mut s);
        let _ = std::io::copy(&mut err, &mut std::io::sink());
        String::from_utf8_lossy(&s).into_owned()
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Timeout(label));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(GitError::Io(e.to_string())),
        }
    };
    let (stdout, truncated) = out_t.join().unwrap_or_default();
    let stderr = err_t.join().unwrap_or_default();
    Ok(GitOutput { code: status.code().unwrap_or(-1), stdout, stderr: stderr.trim().to_string(), truncated })
}

/// Runs git, requires exit code 0, returns trimmed stdout.
pub fn git(cwd: &Path, args: &[&str]) -> GitResult<String> {
    git_timeout(cwd, args, DEFAULT_TIMEOUT)
}

pub fn git_timeout(cwd: &Path, args: &[&str], timeout: Duration) -> GitResult<String> {
    let o = run_git_raw(cwd, args, timeout, MAX_STDOUT)?;
    if o.code != 0 {
        return Err(GitError::Failed { cmd: args.join(" "), code: o.code, stderr: o.stderr });
    }
    Ok(o.stdout_string().trim().to_string())
}

/// Exit code 0 => true, 1 => false, anything else is an error (for `--quiet` style probes).
pub fn git_probe(cwd: &Path, args: &[&str]) -> GitResult<bool> {
    let o = run_git_raw(cwd, args, DEFAULT_TIMEOUT, 1024)?;
    match o.code {
        0 => Ok(true),
        1 => Ok(false),
        code => Err(GitError::Failed { cmd: args.join(" "), code, stderr: o.stderr }),
    }
}
