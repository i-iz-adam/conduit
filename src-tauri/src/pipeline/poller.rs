//! Autopilot: polls the workspace repository for open issues carrying the trigger label (default `conduit:auto`) and
//! starts a pipeline run for each one that has no run yet. Entirely user-controlled: off by default, per workspace,
//! with its own interval and connection. It starts runs one after another (the service runs one at a time), and an
//! issue that already has a run (done, failed, cancelled...) is never started again by the poller, so a broken issue
//! cannot loop and burn quota; the person retries it from the Director view.

use super::sync::sync_issues;
use super::PipelineService;
use crate::connectors::github::IssueQuery;
use crate::connectors::{normalize_alias, GITHUB};
use crate::db::Database;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const MIN_INTERVAL: u64 = 60;
pub const MAX_INTERVAL: u64 = 3600;
const MAX_STARTS_PER_POLL: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct AutopilotConfig {
    pub enabled: bool,
    pub interval_secs: u64,
    /// Alias of the GitHub connection to poll with; `None` = the workspace default.
    pub instance: Option<String>,
    pub label: String,
}

impl Default for AutopilotConfig {
    fn default() -> Self {
        Self { enabled: false, interval_secs: 300, instance: None, label: "conduit:auto".into() }
    }
}

fn key(ws: &str) -> String {
    format!("autopilot:{ws}")
}

pub fn load(db: &Database, ws: &str) -> AutopilotConfig {
    db.kv_get(&key(ws)).ok().flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

pub fn validate(c: &AutopilotConfig) -> Result<AutopilotConfig, String> {
    let mut c = c.clone();
    if !(MIN_INTERVAL..=MAX_INTERVAL).contains(&c.interval_secs) {
        return Err(format!("the interval must be between {MIN_INTERVAL} and {MAX_INTERVAL} seconds"));
    }
    c.label = c.label.trim().to_string();
    if c.label.is_empty() || c.label.chars().count() > 50 || c.label.contains(',') || c.label.chars().any(|ch| ch.is_control()) {
        return Err("the trigger label must be 1 to 50 characters without commas".into());
    }
    c.instance = match c.instance.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(a) => Some(normalize_alias(a, GITHUB)?),
        None => None,
    };
    Ok(c)
}

pub fn save(db: &Database, ws: &str, c: &AutopilotConfig) -> Result<AutopilotConfig, String> {
    let c = validate(c)?;
    db.kv_set(&key(ws), &serde_json::to_string(&c).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let _ = db.audit(Some(ws), "user", &format!("autopilot {} (every {}s, label {})", if c.enabled { "on" } else { "off" }, c.interval_secs, c.label), "APPROVED");
    Ok(c)
}

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PollReport {
    pub workspace_id: String,
    pub at: i64,
    pub found: usize,
    pub started: Vec<u64>,
    /// Labelled issues that already have a run.
    pub known: usize,
    pub error: Option<String>,
}

pub async fn poll_once(svc: &Arc<PipelineService>, ws: &str) -> PollReport {
    let d = &svc.deps;
    let cfg = load(&d.db, ws);
    let mut rep = PollReport { workspace_id: ws.to_string(), at: crate::db::now_secs(), ..Default::default() };
    let g = match d.connectors.github_for(ws, cfg.instance.as_deref()).await {
        Ok(g) => g,
        Err(e) => {
            rep.error = Some(e.to_string());
            return rep;
        }
    };
    let issues = match g.api.list_issues(&g.repo, &IssueQuery { state: "open".into(), labels: vec![cfg.label.clone()], limit: 50 }).await {
        Ok(i) => i,
        Err(e) => {
            d.connectors.note_failure(&g.instance.id, &e);
            rep.error = Some(e.to_string());
            return rep;
        }
    };
    rep.found = issues.len();
    for i in issues {
        if d.db.run_for_issue(ws, i.number as i64).ok().flatten().is_some() {
            rep.known += 1;
            continue;
        }
        if rep.started.len() >= MAX_STARTS_PER_POLL {
            break;
        }
        match svc.start(ws, i.number, Some(&g.instance.alias), "label").await {
            Ok(_) => rep.started.push(i.number),
            Err(e) => rep.error = Some(format!("#{}: {e}", i.number)),
        }
    }
    // Keep the issue memory fresh while we are talking to GitHub anyway. Failures here never fail the poll.
    let _ = sync_issues(&d.db, &d.connectors, ws, Some(&g.instance.alias)).await;
    rep
}

#[derive(Default)]
pub struct PollState {
    pub last: Mutex<HashMap<String, PollReport>>,
}

/// Background loop: wakes every 20 s, polls each enabled workspace when its interval has elapsed.
pub fn spawn_loop(svc: Arc<PipelineService>, state: Arc<PollState>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let mut due: HashMap<String, Instant> = HashMap::new();
        loop {
            let workspaces = svc.deps.db.list_workspaces().unwrap_or_default();
            for w in workspaces {
                let cfg = load(&svc.deps.db, &w.id);
                if !cfg.enabled {
                    due.remove(&w.id);
                    continue;
                }
                let next = due.get(&w.id).copied().unwrap_or_else(Instant::now);
                if Instant::now() < next {
                    continue;
                }
                let rep = poll_once(&svc, &w.id).await;
                svc.deps.events.emit("autopilot:status", json!({ "report": rep }));
                state.last.lock().unwrap_or_else(|e| e.into_inner()).insert(w.id.clone(), rep);
                due.insert(w.id.clone(), Instant::now() + Duration::from_secs(cfg.interval_secs));
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_to_off_and_is_validated() {
        let d = Database::open_in_memory().unwrap();
        let ws = d.add_workspace(std::env::temp_dir().to_str().unwrap()).unwrap().id;
        assert!(!load(&d, &ws).enabled, "autopilot is off until the person turns it on");
        let ok = save(&d, &ws, &AutopilotConfig { enabled: true, interval_secs: 120, instance: Some("@Self-Dev".into()), label: " conduit:auto ".into() }).unwrap();
        assert_eq!((ok.interval_secs, ok.instance.as_deref(), ok.label.as_str()), (120, Some("self-dev"), "conduit:auto"));
        assert_eq!(load(&d, &ws), ok);
        for bad in [AutopilotConfig { interval_secs: 5, ..Default::default() }, AutopilotConfig { interval_secs: 99_999, ..Default::default() }, AutopilotConfig { label: "a,b".into(), ..Default::default() }, AutopilotConfig { label: "  ".into(), ..Default::default() }, AutopilotConfig { instance: Some("Bad Alias!".into()), ..Default::default() }] {
            assert!(save(&d, &ws, &bad).is_err(), "{bad:?}");
        }
        assert_eq!(load(&d, &ws), ok, "a rejected save changes nothing");
    }
}
