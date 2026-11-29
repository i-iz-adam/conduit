//! Index the workspace repository's open issues into memory (bucket `issue`) so `search_issues` and the pipeline's
//! "related issues" hint can find them. Incremental: only issues whose `updated_at` changed are fetched in full.

use crate::connectors::github::{GhError, IssueQuery};
use crate::connectors::ConnectorRegistry;
use crate::db::Database;
use crate::index::issues::{index_issue, plan_sync};
use serde::Serialize;
use std::sync::Arc;

const LIST_LIMIT: usize = 100;

#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub listed: usize,
    pub fetched: usize,
    pub removed: usize,
    pub unchanged: usize,
    /// Changed issues left for the next sync (one sync fetches a bounded number).
    pub deferred: usize,
    pub indexed_total: usize,
}

pub async fn sync_issues(db: &Arc<Database>, connectors: &Arc<ConnectorRegistry>, workspace_id: &str, alias: Option<&str>) -> Result<SyncReport, String> {
    let g = connectors.github_for(workspace_id, alias).await.map_err(|e| e.to_string())?;
    let listed = match g.api.list_issues(&g.repo, &IssueQuery { state: "open".into(), labels: vec![], limit: LIST_LIMIT }).await {
        Ok(l) => l,
        Err(e) => {
            connectors.note_failure(&g.instance.id, &e);
            return Err(e.to_string());
        }
    };
    let existing = db.issue_meta_list(workspace_id).map_err(|e| e.to_string())?;
    let plan = plan_sync(&existing, &listed, listed.len() < LIST_LIMIT);
    let mut report = SyncReport { listed: listed.len(), unchanged: plan.unchanged, deferred: plan.deferred, ..Default::default() };
    for n in &plan.fetch {
        match g.api.get_issue(&g.repo, *n).await {
            Ok(detail) => {
                index_issue(db, workspace_id, &g.instance.id, &detail).map_err(|e| e.to_string())?;
                report.fetched += 1;
            }
            // Out of requests: stop, the rest follows next time. Any other per-issue error skips just that issue.
            Err(e @ GhError::RateLimited { .. }) | Err(e @ GhError::Auth(_)) => {
                connectors.note_failure(&g.instance.id, &e);
                return Err(e.to_string());
            }
            Err(_) => report.deferred += 1,
        }
    }
    for n in &plan.remove {
        db.issue_unindex(workspace_id, *n).map_err(|e| e.to_string())?;
        report.removed += 1;
    }
    report.indexed_total = db.issue_meta_list(workspace_id).map(|v| v.len()).unwrap_or(0);
    Ok(report)
}
