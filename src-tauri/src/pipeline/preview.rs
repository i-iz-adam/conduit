//! "Launch Preview Build": runs `pnpm tauri dev` inside a worktree so the person can try Conduit's new UI before
//! merging the pull request that changes it.
//!
//! * `CONDUIT_PROFILE=dev` gives the preview its own data folder and its own keyring namespace (see `lib.rs`), so it can
//!   never open the real database or read the real tokens.
//! * It builds into its own cargo target folder (not the one verification uses), so a running preview never locks
//!   files that `cargo test` needs.
//! * argv only (no shell), the `pnpm` `.cmd` shim is resolved by the exec runner, and the process tree is killed on
//!   Stop, on a timeout and when Conduit exits.
//! * One preview at a time; starting another stops the first.

use crate::db::WorktreeRow;
use crate::events::EventSink;
use crate::exec::runner::{CancelToken, ExecService, RunSpec};
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEV_PORT_DEFAULT: u16 = 1420;
const MAX_RUN: Duration = Duration::from_secs(4 * 3600);

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PreviewInfo {
    pub running: bool,
    pub worktree_id: Option<String>,
    pub run_id: Option<String>,
    pub started_at: Option<i64>,
    /// "installing" | "running" | "" (stopped)
    pub stage: String,
    pub message: String,
}

struct Active {
    info: PreviewInfo,
    cancel: CancelToken,
}

pub struct PreviewService {
    exec: Arc<ExecService>,
    events: Arc<dyn EventSink>,
    target_root: PathBuf,
    argv: Vec<String>,
    state: Mutex<Option<Active>>,
    /// Set by tests to skip the dev-server port check.
    check_port: bool,
}

/// `build.devUrl` of a Tauri v2 config (`http://localhost:1420`) -> its port.
pub fn dev_port(conf_json: &str) -> u16 {
    serde_json::from_str::<serde_json::Value>(conf_json)
        .ok()
        .and_then(|v| v["build"]["devUrl"].as_str().map(str::to_string))
        .and_then(|u| url::Url::parse(&u).ok())
        .and_then(|u| u.port_or_known_default())
        .unwrap_or(DEV_PORT_DEFAULT)
}

/// The environment of the preview process. Pure, so the isolation guarantees are tested.
pub fn preview_env(target_dir: &Path, issue: i64) -> Vec<(String, String)> {
    vec![
        ("CONDUIT_PROFILE".into(), "dev".into()),
        ("CONDUIT_PREVIEW_OF".into(), format!("issue-{issue}")),
        ("CARGO_TARGET_DIR".into(), crate::scope::display_path(target_dir)),
    ]
}

impl PreviewService {
    pub fn new(exec: Arc<ExecService>, events: Arc<dyn EventSink>, target_root: PathBuf) -> Arc<Self> {
        Arc::new(Self { exec, events, target_root, argv: ["pnpm", "tauri", "dev"].iter().map(|s| s.to_string()).collect(), state: Mutex::new(None), check_port: true })
    }

    #[cfg(test)]
    pub fn for_test(exec: Arc<ExecService>, events: Arc<dyn EventSink>, target_root: PathBuf, argv: Vec<String>) -> Arc<Self> {
        Arc::new(Self { exec, events, target_root, argv, state: Mutex::new(None), check_port: false })
    }

    pub fn info(&self) -> PreviewInfo {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|a| a.info.clone()).unwrap_or_default()
    }

    fn emit(&self, info: &PreviewInfo) {
        self.events.emit("preview:state", json!({ "preview": info }));
    }

    /// Kills the preview (and everything it started). Returns whether one was running.
    pub fn stop(&self) -> bool {
        let a = self.state.lock().unwrap_or_else(|e| e.into_inner()).take();
        match a {
            Some(a) => {
                a.cancel.cancel();
                self.emit(&PreviewInfo { message: "Preview stopped".into(), ..Default::default() });
                true
            }
            None => false,
        }
    }

    pub fn start(self: &Arc<Self>, wt: &WorktreeRow) -> Result<PreviewInfo, String> {
        let root = PathBuf::from(&wt.path);
        if !root.is_dir() {
            return Err("the worktree folder is missing".into());
        }
        let conf = std::fs::read_to_string(root.join("src-tauri").join("tauri.conf.json")).map_err(|_| "this worktree is not a Tauri app (no src-tauri/tauri.conf.json), so there is nothing to preview".to_string())?;
        if !root.join("package.json").is_file() {
            return Err("this worktree has no package.json".into());
        }
        if let Some(cur) = self.state.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if cur.info.worktree_id.as_deref() == Some(wt.id.as_str()) {
                return Ok(cur.info.clone());
            }
        }
        self.stop();
        if self.check_port {
            let port = dev_port(&conf);
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
                return Err(format!("port {port} (the Vite dev server) is already in use. Another `pnpm tauri dev` may be running, possibly Conduit itself. Stop it and try again."));
            }
        }
        let run_id = uuid::Uuid::new_v4().to_string();
        let cancel = CancelToken::new();
        let needs_install = !root.join("node_modules").is_dir() && root.join("pnpm-lock.yaml").is_file();
        let info = PreviewInfo { running: true, worktree_id: Some(wt.id.clone()), run_id: Some(run_id.clone()), started_at: Some(crate::db::now_secs()), stage: if needs_install { "installing".into() } else { "running".into() }, message: if needs_install { "Installing dependencies first".into() } else { "First build of a worktree can take many minutes".into() } };
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(Active { info: info.clone(), cancel: cancel.clone() });
        self.emit(&info);

        let me = self.clone();
        let (argv, env, issue, wt_id) = (self.argv.clone(), preview_env(&self.target_root.join(&wt.workspace_id), wt.issue_number), wt.issue_number, wt.id.clone());
        let rid = run_id.clone();
        tokio::spawn(async move {
            if needs_install {
                let mut spec = RunSpec::new("preview: pnpm install --frozen-lockfile", ["pnpm", "install", "--frozen-lockfile"].iter().map(|s| s.to_string()).collect(), root.clone());
                spec.timeout = Duration::from_secs(1800);
                let r = me.exec.run(&uuid::Uuid::new_v4().to_string(), spec, Some(cancel.clone())).await;
                if !r.success() {
                    me.finish(&rid, format!("dependency install failed ({}); see the terminal", r.error.unwrap_or_else(|| format!("exit {:?}", r.exit_code))));
                    return;
                }
                let mut s = me.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(a) = s.as_mut().filter(|a| a.info.run_id.as_deref() == Some(rid.as_str())) {
                    a.info.stage = "running".into();
                    a.info.message = "First build of a worktree can take many minutes".into();
                    let i = a.info.clone();
                    drop(s);
                    me.emit(&i);
                }
            }
            let mut spec = RunSpec::new(format!("preview of issue #{issue}: {}", argv.join(" ")), argv, root);
            spec.timeout = MAX_RUN;
            spec.env = env;
            let r = me.exec.run(&rid, spec, Some(cancel)).await;
            let msg = if r.cancelled {
                "Preview stopped".to_string()
            } else if r.timed_out {
                "Preview stopped after 4 hours".to_string()
            } else if let Some(e) = r.error {
                e
            } else {
                format!("Preview exited (code {})", r.exit_code.map(|c| c.to_string()).unwrap_or_else(|| "?".into()))
            };
            let _ = wt_id;
            me.finish(&rid, msg);
        });
        Ok(info)
    }

    /// Clears the state if it still belongs to this run (a newer preview must not be wiped by an older one ending).
    fn finish(&self, run_id: &str, message: String) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.as_ref().map(|a| a.info.run_id.as_deref() == Some(run_id)).unwrap_or(false) {
            *s = None;
            drop(s);
            self.emit(&PreviewInfo { message, ..Default::default() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::CollectSink;

    fn wt(path: &Path) -> WorktreeRow {
        WorktreeRow { id: "wt1".into(), workspace_id: "w1".into(), issue_number: 42, branch: "conduit/issue-42".into(), path: path.to_string_lossy().into(), base_branch: "main".into(), base_sha: "x".into(), created_at: 0 }
    }

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-preview-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_dev_port_comes_from_the_tauri_config() {
        assert_eq!(dev_port(r#"{"build":{"devUrl":"http://localhost:1420"}}"#), 1420);
        assert_eq!(dev_port(r#"{"build":{"devUrl":"http://127.0.0.1:5173/"}}"#), 5173);
        assert_eq!(dev_port("{}"), 1420);
        assert_eq!(dev_port("not json"), 1420);
    }

    #[test]
    fn the_preview_gets_its_own_profile_and_cargo_target() {
        let env = preview_env(Path::new("/data/cargo-target-preview/w1"), 42);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("CONDUIT_PROFILE"), Some("dev"));
        assert_eq!(get("CONDUIT_PREVIEW_OF"), Some("issue-42"));
        assert!(get("CARGO_TARGET_DIR").unwrap().contains("cargo-target-preview"));
    }

    #[test]
    fn it_refuses_folders_that_are_not_tauri_apps() {
        let sink = Arc::new(CollectSink::default());
        let svc = PreviewService::for_test(Arc::new(ExecService::new(sink.clone(), None)), sink, tmp(), vec!["git".into(), "--version".into()]);
        let dir = tmp();
        assert!(svc.start(&wt(&dir)).unwrap_err().contains("not a Tauri app"));
        std::fs::create_dir_all(dir.join("src-tauri")).unwrap();
        std::fs::write(dir.join("src-tauri/tauri.conf.json"), "{}").unwrap();
        assert!(svc.start(&wt(&dir)).unwrap_err().contains("package.json"));
        assert!(svc.start(&wt(&dir.join("missing"))).unwrap_err().contains("missing"));
        assert!(!svc.info().running && !svc.stop());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn it_runs_in_the_worktree_with_the_dev_profile_and_can_be_stopped() {
        let sink = Arc::new(CollectSink::default());
        let svc = PreviewService::for_test(Arc::new(ExecService::new(sink.clone(), None)), sink.clone(), tmp(), vec!["sh".into(), "-c".into(), "echo profile=$CONDUIT_PROFILE target=$CARGO_TARGET_DIR; sleep 30".into()]);
        let dir = tmp();
        std::fs::create_dir_all(dir.join("src-tauri")).unwrap();
        std::fs::write(dir.join("src-tauri/tauri.conf.json"), "{}").unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        let info = svc.start(&wt(&dir)).unwrap();
        assert!(info.running && info.stage == "running");
        assert_eq!(svc.start(&wt(&dir)).unwrap().run_id, info.run_id, "starting the same preview twice reuses it");
        let mut out = String::new();
        for _ in 0..100 {
            out = sink.named("exec:output").iter().filter_map(|v| v["text"].as_str()).collect::<String>();
            if out.contains("profile=dev") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(out.contains("profile=dev") && out.contains("target=/") && out.contains("/w1"), "{out}");
        assert!(svc.stop());
        for _ in 0..100 {
            if !sink.named("exec:finished").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let fin = sink.named("exec:finished");
        assert_eq!(fin[0]["cancelled"], true, "Stop kills the process instead of waiting 30 s");
        assert!(!svc.info().running);
    }
}
