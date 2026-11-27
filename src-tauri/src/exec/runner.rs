use super::resolve::resolve_program;
use crate::events::EventSink;
use crate::scope::display_path;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

// ------------------------------------------------------------------ cancellation

#[derive(Clone)]
pub struct CancelToken {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx: Arc::new(tx), rx }
    }
    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }
    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await; // sender gone without cancelling: never fires
            }
        }
    }
}

// ------------------------------------------------------------------ tree kill

/// Kills `pid` and everything it started. Windows: `taskkill /T /F` (walks the child tree). Unix: the
/// child was made a process-group leader at spawn, so signal the whole group.
pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    #[cfg(unix)]
    {
        // SAFETY: plain syscall; a negative pid addresses the process group we created.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

/// Kills the tree when dropped, so aborting the agent task (Stop button) can never orphan `cargo`.
struct TreeGuard(Option<u32>);
impl Drop for TreeGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            kill_process_tree(pid);
        }
    }
}

// ------------------------------------------------------------------ output handling

/// Keeps the first and last part of a stream and counts what fell in between.
pub struct Capture {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    head_cap: usize,
    tail_cap: usize,
    pub dropped: usize,
}

impl Capture {
    pub fn new(max: usize) -> Self {
        let head_cap = max * 6 / 10;
        Self { head: Vec::new(), tail: Default::default(), head_cap, tail_cap: max - head_cap, dropped: 0 }
    }
    pub fn push(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        if self.head.len() < self.head_cap && self.tail.is_empty() {
            let take = rest.len().min(self.head_cap - self.head.len());
            self.head.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        for &b in rest {
            if self.tail.len() == self.tail_cap {
                self.tail.pop_front();
                self.dropped += 1;
            }
            self.tail.push_back(b);
        }
    }
    pub fn into_string(self) -> String {
        let head = String::from_utf8_lossy(&self.head).into_owned();
        let tail_bytes: Vec<u8> = self.tail.into_iter().collect();
        if self.dropped == 0 {
            return head + &String::from_utf8_lossy(&tail_bytes);
        }
        // The cut may land inside a multi-byte character; lossy decoding handles it.
        format!("{head}\n[... {} bytes omitted ...]\n{}", self.dropped, String::from_utf8_lossy(&tail_bytes))
    }
}

/// Decodes a byte stream arriving in arbitrary chunks without splitting multi-byte characters.
#[derive(Default)]
pub struct Utf8Chunker {
    pending: Vec<u8>,
}

impl Utf8Chunker {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(s) => {
                    out.push_str(s);
                    self.pending.clear();
                    return out;
                }
                Err(e) => {
                    let good = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&self.pending[..good]).unwrap_or(""));
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{fffd}');
                            self.pending.drain(..good + n);
                        }
                        None => {
                            self.pending.drain(..good); // incomplete tail: wait for more bytes
                            return out;
                        }
                    }
                }
            }
        }
    }
    pub fn finish(&mut self) -> String {
        let s = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        s
    }
}

/// Removes ANSI escape sequences (colours, cursor moves, OSC titles) and normalises line endings.
pub fn clean_terminal_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => match it.peek() {
                Some('[') => {
                    it.next();
                    for n in it.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&n) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    it.next();
                    while let Some(n) = it.next() {
                        if n == '\u{7}' || (n == '\u{1b}' && it.peek() == Some(&'\\')) {
                            if n == '\u{1b}' {
                                it.next();
                            }
                            break;
                        }
                    }
                }
                _ => {
                    it.next();
                }
            },
            '\r' => {
                if it.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

const ENV_ALLOW: [&str; 44] = [
    "PATH", "PATHEXT", "SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "WINDIR", "TEMP", "TMP", "TMPDIR", "HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH",
    "APPDATA", "LOCALAPPDATA", "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES", "USERNAME", "USERDOMAIN",
    "COMPUTERNAME", "OS", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "PNPM_HOME", "VOLTA_HOME",
    "NVM_HOME", "NVM_SYMLINK", "FNM_DIR", "LANG", "LC_ALL", "TERM", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "SSL_CERT_FILE", "SSL_CERT_DIR",
    "DISPLAY", "WAYLAND_DISPLAY",
];

/// Child processes get a minimal environment: tokens such as GITHUB_TOKEN or *_API_KEY in Conduit's own
/// environment are never handed to commands an agent runs.
pub fn scrubbed_env(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    vars.filter(|(k, _)| ENV_ALLOW.contains(&k.to_ascii_uppercase().as_str())).collect()
}

// ------------------------------------------------------------------ the service

#[derive(Debug, Clone)]
pub struct RunSpec {
    pub label: String,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub timeout: Duration,
    /// Cap per stream (stdout and stderr each).
    pub max_output_bytes: usize,
    pub env: Vec<(String, String)>,
}

impl RunSpec {
    pub fn new(label: impl Into<String>, argv: Vec<String>, cwd: PathBuf) -> Self {
        Self { label: label.into(), argv, cwd, timeout: Duration::from_secs(600), max_output_bytes: 1 << 20, env: vec![] }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunResult {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub truncated_bytes: usize,
    /// Could not start (program not found, bad cwd...).
    pub error: Option<String>,
}

impl RunResult {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out && !self.cancelled && self.error.is_none()
    }
}

const UI_EMIT_BUDGET: usize = 2 * 1024 * 1024;
const GRACE: Duration = Duration::from_secs(2);

pub struct ExecService {
    sink: Arc<dyn EventSink>,
    runs: Mutex<HashMap<String, CancelToken>>,
    /// Shared per-workspace cargo target dir root, so every worktree reuses compiled dependencies.
    cargo_target_root: Option<PathBuf>,
}

impl ExecService {
    pub fn new(sink: Arc<dyn EventSink>, cargo_target_root: Option<PathBuf>) -> Self {
        Self { sink, runs: Mutex::new(HashMap::new()), cargo_target_root }
    }

    pub fn cancel(&self, run_id: &str) -> bool {
        match self.runs.lock().unwrap().get(run_id) {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    pub fn active_runs(&self) -> Vec<String> {
        self.runs.lock().unwrap().keys().cloned().collect()
    }

    /// Extra environment for a command: cargo builds share one target dir per workspace.
    pub fn env_for(&self, argv0: &str, workspace_id: Option<&str>) -> Vec<(String, String)> {
        match (&self.cargo_target_root, workspace_id, argv0) {
            (Some(root), Some(ws), "cargo") => vec![("CARGO_TARGET_DIR".into(), root.join(ws).display().to_string())],
            _ => vec![],
        }
    }

    pub async fn run(&self, run_id: &str, spec: RunSpec, cancel: Option<CancelToken>) -> RunResult {
        let cancel = cancel.unwrap_or_default();
        self.runs.lock().unwrap().insert(run_id.to_string(), cancel.clone());
        let result = self.run_inner(run_id, &spec, &cancel).await;
        self.runs.lock().unwrap().remove(run_id);
        self.sink.emit(
            "exec:finished",
            json!({"runId": run_id, "exitCode": result.exit_code, "timedOut": result.timed_out, "cancelled": result.cancelled,
                   "durationMs": result.duration_ms, "truncatedBytes": result.truncated_bytes, "error": result.error}),
        );
        result
    }

    async fn run_inner(&self, run_id: &str, spec: &RunSpec, cancel: &CancelToken) -> RunResult {
        let started = Instant::now();
        let mut result = RunResult::default();
        self.sink.emit("exec:started", json!({"runId": run_id, "label": spec.label, "argv": spec.argv, "cwd": display_path(&spec.cwd)}));
        let fail = |mut r: RunResult, msg: String| {
            r.error = Some(msg);
            r.duration_ms = started.elapsed().as_millis() as u64;
            r
        };

        let Some(program_name) = spec.argv.first() else { return fail(result, "empty argv".into()) };
        let Some(program) = resolve_program(program_name) else {
            return fail(result, format!("`{program_name}` was not found on PATH. Install it (or fix PATH) and restart Conduit"));
        };
        if !spec.cwd.is_dir() {
            return fail(result, format!("working directory does not exist: {}", display_path(&spec.cwd)));
        }

        let mut cmd = tokio::process::Command::new(&program);
        cmd.args(&spec.argv[1..])
            .current_dir(display_path(&spec.cwd)) // never a \\?\ verbatim path: cmd.exe shims reject it
            .env_clear()
            .envs(scrubbed_env(std::env::vars()))
            .envs([("NO_COLOR", "1"), ("CARGO_TERM_COLOR", "never"), ("FORCE_COLOR", "0"), ("TERM", "dumb"), ("GIT_TERMINAL_PROMPT", "0")])
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        #[cfg(unix)]
        cmd.process_group(0); // own group, so the whole tree can be signalled

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return fail(result, format!("could not start `{program_name}`: {e}")),
        };
        let mut guard = TreeGuard(child.id());
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(bool, Vec<u8>)>();
        let r_out = spawn_reader(stdout, false, tx.clone());
        let r_err = spawn_reader(stderr, true, tx.clone());
        drop(tx);

        let (mut cap_out, mut cap_err) = (Capture::new(spec.max_output_bytes), Capture::new(spec.max_output_bytes));
        let (mut dec_out, mut dec_err) = (Utf8Chunker::default(), Utf8Chunker::default());
        let (mut buf_out, mut buf_err) = (String::new(), String::new());
        let mut emitted = 0usize;
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let deadline = tokio::time::sleep(spec.timeout);
        tokio::pin!(deadline);
        let mut killed = false;
        let sink = &self.sink;

        let flush = |buf: &mut String, stream: &str, emitted: &mut usize| {
            if buf.is_empty() {
                return;
            }
            let text = clean_terminal_text(buf);
            buf.clear();
            if *emitted < UI_EMIT_BUDGET {
                *emitted += text.len();
                sink.emit("exec:output", json!({"runId": run_id, "stream": stream, "text": text}));
                if *emitted >= UI_EMIT_BUDGET {
                    sink.emit("exec:output", json!({"runId": run_id, "stream": "system", "text": "\n[live output paused: too much output; the full result is still captured]\n"}));
                }
            }
        };
        macro_rules! absorb {
            ($is_err:expr, $bytes:expr) => {
                if $is_err {
                    cap_err.push(&$bytes);
                    buf_err.push_str(&dec_err.push(&$bytes));
                } else {
                    cap_out.push(&$bytes);
                    buf_out.push_str(&dec_out.push(&$bytes));
                }
            };
        }

        // Pump output until the process ends. A timeout or cancel kills the tree, after which `wait`
        // resolves and the loop ends the same way.
        let status = loop {
            tokio::select! {
                biased;
                status = child.wait() => break status,
                _ = &mut deadline, if !killed => {
                    result.timed_out = true;
                    killed = true;
                    if let Some(pid) = child.id() { kill_process_tree(pid); }
                    let _ = child.start_kill();
                }
                _ = cancel.cancelled(), if !killed => {
                    result.cancelled = true;
                    killed = true;
                    if let Some(pid) = child.id() { kill_process_tree(pid); }
                    let _ = child.start_kill();
                }
                Some((is_err, bytes)) = rx.recv() => {
                    absorb!(is_err, bytes);
                    if buf_out.len() + buf_err.len() > 8192 {
                        flush(&mut buf_out, "stdout", &mut emitted);
                        flush(&mut buf_err, "stderr", &mut emitted);
                    }
                }
                // Buffered text must reach the UI even if the process then goes quiet for minutes.
                _ = tick.tick() => {
                    flush(&mut buf_out, "stdout", &mut emitted);
                    flush(&mut buf_err, "stderr", &mut emitted);
                }
            }
        };
        guard.0 = None; // the root process is gone; nothing left to kill by pid

        // Drain what is still queued. A straggler grandchild holding the pipes open cannot stall us past GRACE.
        let drain_until = Instant::now() + GRACE;
        while let Ok(Some((is_err, bytes))) = tokio::time::timeout(drain_until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)), rx.recv()).await {
            absorb!(is_err, bytes);
        }
        r_out.abort();
        r_err.abort();
        buf_out.push_str(&dec_out.finish());
        buf_err.push_str(&dec_err.finish());
        flush(&mut buf_out, "stdout", &mut emitted);
        flush(&mut buf_err, "stderr", &mut emitted);

        result.exit_code = status.ok().and_then(|s| s.code());
        result.truncated_bytes = cap_out.dropped + cap_err.dropped;
        result.stdout = clean_terminal_text(&cap_out.into_string());
        result.stderr = clean_terminal_text(&cap_err.into_string());
        result.duration_ms = started.elapsed().as_millis() as u64;
        result
    }
}

fn spawn_reader<R>(mut r: R, is_err: bool, tx: tokio::sync::mpsc::UnboundedSender<(bool, Vec<u8>)>) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match r.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((is_err, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::CollectSink;

    fn svc() -> (Arc<CollectSink>, ExecService) {
        let sink = Arc::new(CollectSink::default());
        (sink.clone(), ExecService::new(sink, None))
    }
    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn spec(argv: &[&str], timeout_ms: u64) -> RunSpec {
        let mut s = RunSpec::new("test", argv.iter().map(|s| s.to_string()).collect(), tmp());
        s.timeout = Duration::from_millis(timeout_ms);
        s
    }
    #[cfg(target_os = "linux")]
    fn pid_alive(pid: i32) -> bool {
        // A zombie is dead for our purposes (the sandbox's init may never reap it).
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(s) => s.rsplit(')').next().map(|r| r.trim_start().chars().next() != Some('Z')).unwrap_or(false),
            Err(_) => false,
        }
    }

    #[test]
    fn capture_keeps_head_and_tail_and_counts_the_gap() {
        let mut c = Capture::new(100);
        for i in 0..50 {
            c.push(format!("line{i:02}\n").as_bytes());
        }
        assert!(c.dropped > 0);
        let s = c.into_string();
        assert!(s.starts_with("line00\n") && s.contains("bytes omitted") && s.trim_end().ends_with("line49"), "{s}");
        let mut small = Capture::new(100);
        small.push(b"short");
        assert_eq!((small.dropped, small.into_string().as_str()), (0, "short"));
    }

    #[test]
    fn utf8_chunker_never_splits_characters() {
        let bytes = "héllo 🦀 wörld".as_bytes();
        let mut ch = Utf8Chunker::default();
        let mut out = String::new();
        for b in bytes.chunks(1) {
            out.push_str(&ch.push(b));
        }
        out.push_str(&ch.finish());
        assert_eq!(out, "héllo 🦀 wörld");
        let mut bad = Utf8Chunker::default();
        assert_eq!(bad.push(&[b'a', 0xff, b'b']), "a\u{fffd}b");
    }

    #[test]
    fn terminal_text_loses_ansi_and_normalises_newlines() {
        assert_eq!(clean_terminal_text("\u{1b}[31mred\u{1b}[0m ok"), "red ok");
        assert_eq!(clean_terminal_text("a\r\nb\rc"), "a\nb\nc");
        assert_eq!(clean_terminal_text("\u{1b}]0;title\u{7}after"), "after");
        assert_eq!(clean_terminal_text("tab\tkept\u{0}"), "tab\tkept");
    }

    #[test]
    fn environment_is_scrubbed_of_secrets() {
        let vars = vec![
            ("PATH", "/bin"), ("Path", "C:\\x"), ("GITHUB_TOKEN", "ghp_x"), ("ANTHROPIC_API_KEY", "sk-x"), ("CARGO_REGISTRY_TOKEN", "t"),
            ("NODE_AUTH_TOKEN", "n"), ("USERPROFILE", "C:\\Users\\me"), ("SystemRoot", "C:\\Windows"), ("AWS_SECRET_ACCESS_KEY", "a"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let kept: Vec<String> = scrubbed_env(vars).into_iter().map(|(k, _)| k).collect();
        assert_eq!(kept, ["PATH", "Path", "USERPROFILE", "SystemRoot"]);
    }

    #[tokio::test]
    async fn runs_a_command_streams_output_and_reports_the_exit() {
        let (sink, svc) = svc();
        let r = svc.run("r1", spec(&["echo", "hello conduit"], 10_000), None).await;
        assert!(r.success(), "{r:?}");
        assert_eq!(r.stdout.trim(), "hello conduit");
        let outs: String = sink.named("exec:output").iter().map(|v| v["text"].as_str().unwrap().to_string()).collect();
        assert!(outs.contains("hello conduit"));
        assert_eq!(sink.named("exec:started")[0]["argv"][0], "echo");
        let fin = &sink.named("exec:finished")[0];
        assert_eq!((fin["exitCode"].as_i64(), fin["timedOut"].as_bool(), fin["runId"].as_str()), (Some(0), Some(false), Some("r1")));
        assert!(svc.active_runs().is_empty());
    }

    #[tokio::test]
    async fn reports_failures_missing_programs_and_bad_cwd_without_panicking() {
        let (_s, svc) = svc();
        let r = svc.run("a", spec(&["definitely-not-a-real-program-xyz"], 5_000), None).await;
        assert!(r.error.as_deref().unwrap().contains("not found on PATH") && !r.success());
        let mut bad = spec(&["echo", "x"], 5_000);
        bad.cwd = PathBuf::from("/definitely/not/a/dir");
        assert!(svc.run("b", bad, None).await.error.unwrap().contains("working directory"));
        let r = svc.run("c", spec(&["ls", "/definitely/not/here"], 5_000), None).await;
        assert!(r.exit_code.unwrap_or(0) != 0 && !r.stderr.is_empty() && !r.success());
    }

    #[tokio::test]
    async fn runs_in_the_given_directory_with_a_scrubbed_environment() {
        let (_s, svc) = svc();
        std::env::set_var("GITHUB_TOKEN", "ghp_should_not_leak");
        let s = spec(&["pwd"], 5_000);
        let want = std::fs::canonicalize(&s.cwd).unwrap();
        let r = svc.run("p", s, None).await;
        assert_eq!(std::fs::canonicalize(r.stdout.trim()).unwrap(), want);
        let env = svc.run("e", spec(&["env"], 5_000), None).await;
        assert!(env.stdout.contains("PATH=") && !env.stdout.contains("GITHUB_TOKEN") && !env.stdout.contains("ghp_should_not_leak"));
        assert!(env.stdout.contains("NO_COLOR=1"));
    }

    #[tokio::test]
    async fn enforces_the_timeout() {
        let (sink, svc) = svc();
        let t = Instant::now();
        let r = svc.run("t", spec(&["sleep", "30"], 300), None).await;
        assert!(r.timed_out && !r.success() && t.elapsed() < Duration::from_secs(8), "{r:?} after {:?}", t.elapsed());
        assert_eq!(sink.named("exec:finished")[0]["timedOut"], true);
    }

    #[tokio::test]
    async fn cancellation_stops_a_running_command_promptly() {
        let (_s, svc) = svc();
        let svc = Arc::new(svc);
        let token = CancelToken::new();
        let (s2, t2) = (svc.clone(), token.clone());
        let h = tokio::spawn(async move { s2.run("c1", spec(&["sleep", "30"], 60_000), Some(t2)).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(svc.cancel("c1"), "run is registered while active");
        let r = tokio::time::timeout(Duration::from_secs(8), h).await.expect("cancel must end the run").unwrap();
        assert!(r.cancelled && !r.timed_out && !r.success());
        assert!(!svc.cancel("c1"), "finished runs are unregistered");
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn output_is_capped_but_keeps_the_start_and_the_end() {
        let (sink, svc) = svc();
        let mut s = spec(&["seq", "1", "300000"], 20_000);
        s.max_output_bytes = 50_000;
        let r = svc.run("big", s, None).await;
        assert!(r.success() && r.truncated_bytes > 1_000_000, "{}", r.truncated_bytes);
        assert!(r.stdout.starts_with("1\n2\n") && r.stdout.trim_end().ends_with("300000") && r.stdout.contains("bytes omitted"));
        assert!(r.stdout.len() < 60_000);
        let emitted: usize = sink.named("exec:output").iter().map(|v| v["text"].as_str().unwrap().len()).sum();
        assert!(emitted <= UI_EMIT_BUDGET + 200_000, "live output is budgeted, got {emitted}");
    }

    /// The whole tree dies, not just the process we started.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn timeout_kills_grandchildren_too() {
        let (_s, svc) = svc();
        let r = svc.run("tree", spec(&["sh", "-c", "sleep 60 & echo $!; wait"], 600), None).await;
        assert!(r.timed_out);
        let pid: i32 = r.stdout.trim().lines().next().expect("grandchild pid printed").parse().unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!pid_alive(pid), "grandchild {pid} survived the timeout");
    }

    /// Aborting the agent task (Stop button) must not orphan the child.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn dropping_the_run_future_kills_the_process_tree() {
        let (sink, svc) = svc();
        let svc = Arc::new(svc);
        let s2 = svc.clone();
        let h = tokio::spawn(async move { s2.run("drop", spec(&["sh", "-c", "sleep 60 & echo $!; wait"], 60_000), None).await });
        let mut pid = None;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(v) = sink.named("exec:output").first() {
                pid = v["text"].as_str().unwrap().trim().lines().next().and_then(|l| l.parse::<i32>().ok());
                if pid.is_some() {
                    break;
                }
            }
        }
        let pid = pid.expect("grandchild pid streamed");
        assert!(pid_alive(pid));
        h.abort();
        let _ = h.await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!pid_alive(pid), "grandchild {pid} survived dropping the run");
    }

    /// Windows-only: unique ping count lets us find a leaked grandchild. Not run in the Linux sandbox.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_timeout_kills_the_whole_tree() {
        let (_s, svc) = svc();
        let r = svc.run("w", spec(&["cmd", "/C", "ping -n 4321 127.0.0.1"], 800), None).await;
        assert!(r.timed_out);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let q = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\").CommandLine"])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&q.stdout).contains("4321"), "ping grandchild leaked");
    }
}
