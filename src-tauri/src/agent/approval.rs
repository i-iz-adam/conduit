//! Approval tiers, the approval request/decision types, the hub that parks a tool call until the UI
//! answers, and the audit sink. Writes never run on the model's say-so: they run because a policy tier
//! says Auto, or a person pressed Approve on a card showing exactly what will happen.

use crate::db::Database;
use crate::events::EventSink;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    /// Reads inside the workspace: always automatic.
    Read,
    FileWrite,
    Terminal,
    Git,
    /// Writes to GitHub (comments, reviews, merges): they leave the machine, so they always ask unless whitelisted.
    Github,
}

impl ToolCategory {
    pub fn key(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::FileWrite => "file_write",
            Self::Terminal => "terminal",
            Self::Git => "git",
            Self::Github => "github",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "file_write" => Self::FileWrite,
            "terminal" => Self::Terminal,
            "git" => Self::Git,
            "github" => Self::Github,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Auto,
    Card,
    Deny,
}

impl Tier {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "auto" => Self::Auto,
            "card" => Self::Card,
            "deny" => Self::Deny,
            _ => return None,
        })
    }
}

pub trait PolicySource: Send + Sync {
    fn tier(&self, cat: ToolCategory) -> Tier;
}

/// Reads are Auto, everything else defaults to a card; overrides live in `kv` as `policy.<category>`.
impl PolicySource for Database {
    fn tier(&self, cat: ToolCategory) -> Tier {
        if cat == ToolCategory::Read {
            return Tier::Auto;
        }
        self.kv_get(&format!("policy.{}", cat.key())).ok().flatten().and_then(|v| Tier::parse(&v)).unwrap_or(Tier::Card)
    }
}

/// Fixed policy for tests.
pub struct StaticPolicy(pub Tier);
impl PolicySource for StaticPolicy {
    fn tier(&self, cat: ToolCategory) -> Tier {
        if cat == ToolCategory::Read { Tier::Auto } else { self.0 }
    }
}

pub trait AuditSink: Send + Sync {
    fn record(&self, workspace_id: Option<&str>, actor: &str, action: &str, status: &str);
}

impl AuditSink for Database {
    fn record(&self, workspace_id: Option<&str>, actor: &str, action: &str, status: &str) {
        let _ = self.audit(workspace_id, actor, action, status);
    }
}

/// Collects audit rows in memory (tests).
#[derive(Default)]
pub struct MemoryAudit(pub Mutex<Vec<(String, String, String)>>);
impl AuditSink for MemoryAudit {
    fn record(&self, _w: Option<&str>, actor: &str, action: &str, status: &str) {
        self.0.lock().unwrap().push((actor.into(), action.into(), status.into()));
    }
}
impl MemoryAudit {
    pub fn statuses(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().map(|r| r.2.clone()).collect()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub id: String,
    pub run_id: Option<String>,
    pub tool: String,
    pub category: ToolCategory,
    pub summary: String,
    /// What the card renders: {"kind":"diff"|"command"|"file"|"commit"|"verify", ...}
    pub detail: Value,
    pub workspace_id: Option<String>,
    pub root: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Approved,
    Denied(Option<String>),
}

#[async_trait]
pub trait Approver: Send + Sync {
    async fn request(&self, req: ApprovalRequest) -> Decision;
}

struct Pending {
    tx: oneshot::Sender<Decision>,
    req: ApprovalRequest,
}

pub struct ApprovalHub {
    sink: Arc<dyn EventSink>,
    pending: Mutex<HashMap<String, Pending>>,
    timeout: Duration,
}

/// If the waiting future is dropped (Stop pressed, app closing), the card disappears from the UI.
struct Cleanup<'a> {
    hub: &'a ApprovalHub,
    id: String,
    done: bool,
}
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if !self.done && self.hub.pending.lock().unwrap().remove(&self.id).is_some() {
            self.hub.sink.emit("approval:resolved", json!({"id": self.id, "outcome": "cancelled"}));
        }
    }
}

impl ApprovalHub {
    pub fn new(sink: Arc<dyn EventSink>) -> Self {
        Self::with_timeout(sink, Duration::from_secs(30 * 60))
    }
    pub fn with_timeout(sink: Arc<dyn EventSink>, timeout: Duration) -> Self {
        Self { sink, pending: Mutex::new(HashMap::new()), timeout }
    }

    pub fn list(&self) -> Vec<ApprovalRequest> {
        let mut v: Vec<ApprovalRequest> = self.pending.lock().unwrap().values().map(|p| p.req.clone()).collect();
        v.sort_by_key(|r| r.created_at);
        v
    }

    /// Returns false if the request is gone (already answered, cancelled or timed out).
    pub fn respond(&self, id: &str, decision: Decision) -> bool {
        let Some(p) = self.pending.lock().unwrap().remove(id) else { return false };
        let outcome = if decision == Decision::Approved { "approved" } else { "denied" };
        let delivered = p.tx.send(decision).is_ok();
        self.sink.emit("approval:resolved", json!({"id": id, "outcome": outcome}));
        delivered
    }
}

#[async_trait]
impl Approver for ApprovalHub {
    async fn request(&self, req: ApprovalRequest) -> Decision {
        let (tx, rx) = oneshot::channel();
        let id = req.id.clone();
        self.pending.lock().unwrap().insert(id.clone(), Pending { tx, req: req.clone() });
        self.sink.emit("approval:request", serde_json::to_value(&req).unwrap_or(Value::Null));
        let mut cleanup = Cleanup { hub: self, id: id.clone(), done: false };
        let decision = match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(d)) => {
                cleanup.done = true;
                d
            }
            Ok(Err(_)) => Decision::Denied(Some("approval was cancelled".into())),
            Err(_) => {
                if self.pending.lock().unwrap().remove(&id).is_some() {
                    self.sink.emit("approval:resolved", json!({"id": id, "outcome": "timed_out"}));
                }
                cleanup.done = true;
                Decision::Denied(Some("no answer within the approval timeout".into()))
            }
        };
        decision
    }
}

/// Always answers the same way (tests, headless runs).
pub struct FixedApprover(pub Decision);
#[async_trait]
impl Approver for FixedApprover {
    async fn request(&self, _req: ApprovalRequest) -> Decision {
        self.0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::CollectSink;

    fn req(id: &str) -> ApprovalRequest {
        ApprovalRequest { id: id.into(), run_id: None, tool: "write_file".into(), category: ToolCategory::FileWrite, summary: "s".into(), detail: json!({}), workspace_id: None, root: None, created_at: 1 }
    }

    #[tokio::test]
    async fn hub_parks_a_request_until_the_ui_answers() {
        let sink = Arc::new(CollectSink::default());
        let hub = Arc::new(ApprovalHub::new(sink.clone()));
        let h2 = hub.clone();
        let t = tokio::spawn(async move { h2.request(req("a1")).await });
        for _ in 0..50 {
            if !hub.list().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(hub.list().len(), 1);
        assert_eq!(sink.named("approval:request")[0]["id"], "a1");
        assert!(hub.respond("a1", Decision::Approved));
        assert_eq!(t.await.unwrap(), Decision::Approved);
        assert!(hub.list().is_empty());
        assert_eq!(sink.named("approval:resolved")[0]["outcome"], "approved");
        assert!(!hub.respond("a1", Decision::Approved), "answering twice is a no-op");
    }

    #[tokio::test]
    async fn deny_carries_the_reason_and_unknown_ids_are_ignored() {
        let hub = Arc::new(ApprovalHub::new(Arc::new(CollectSink::default())));
        let h2 = hub.clone();
        let t = tokio::spawn(async move { h2.request(req("d1")).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!hub.respond("nope", Decision::Approved));
        hub.respond("d1", Decision::Denied(Some("too risky".into())));
        assert_eq!(t.await.unwrap(), Decision::Denied(Some("too risky".into())));
    }

    #[tokio::test]
    async fn aborting_the_waiting_task_removes_the_card() {
        let sink = Arc::new(CollectSink::default());
        let hub = Arc::new(ApprovalHub::new(sink.clone()));
        let h2 = hub.clone();
        let t = tokio::spawn(async move { h2.request(req("c1")).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(hub.list().len(), 1);
        t.abort();
        let _ = t.await;
        assert!(hub.list().is_empty());
        assert_eq!(sink.named("approval:resolved")[0]["outcome"], "cancelled");
    }

    #[tokio::test]
    async fn unanswered_requests_time_out_as_denied() {
        let sink = Arc::new(CollectSink::default());
        let hub = ApprovalHub::with_timeout(sink.clone(), Duration::from_millis(80));
        let d = hub.request(req("t1")).await;
        assert!(matches!(d, Decision::Denied(Some(m)) if m.contains("timeout")));
        assert!(hub.list().is_empty());
        assert_eq!(sink.named("approval:resolved")[0]["outcome"], "timed_out");
    }

    #[test]
    fn policy_defaults_to_card_overrides_from_kv_and_reads_are_always_auto() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.tier(ToolCategory::FileWrite), Tier::Card);
        assert_eq!(db.tier(ToolCategory::Read), Tier::Auto);
        db.kv_set("policy.terminal", "deny").unwrap();
        db.kv_set("policy.file_write", "auto").unwrap();
        db.kv_set("policy.read", "deny").unwrap(); // ignored: reads cannot be locked out by mistake
        db.kv_set("policy.git", "garbage").unwrap();
        assert_eq!(db.tier(ToolCategory::Github), Tier::Card, "external writes ask by default");
        assert_eq!(ToolCategory::parse("github"), Some(ToolCategory::Github));
        assert_eq!((db.tier(ToolCategory::Terminal), db.tier(ToolCategory::FileWrite), db.tier(ToolCategory::Read), db.tier(ToolCategory::Git)), (Tier::Deny, Tier::Auto, Tier::Auto, Tier::Card));
    }
}
