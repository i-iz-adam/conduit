//! Built-in tools. `current_time` is the Slice 2 demo tool; Slice 3 adds the scoped file, process,
//! verification and git tools.

use super::card_tools::DraftEvent;
use super::exec_tools::{RunCommand, RunVerify};
use super::fs_tools::{ListDir, ReadFile, StrReplace, WriteFile};
use super::git_tools::{GitCommit, GitDiff, GitStatus};
use super::{Tool, ToolContext, ToolError, ToolRegistry};
use crate::cards::{CardDraft, CardInput, CardMode, Export};
use crate::db::Database;
use crate::events::EventSink;
use crate::exec::ExecService;
use crate::router::types::ToolSpec;
use crate::verify::VerifyGate;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

/// Everything the Slice 3 tools need from the app.
#[derive(Clone)]
pub struct ToolDeps {
    pub db: Arc<Database>,
    pub exec: Arc<ExecService>,
    pub gate: Arc<VerifyGate>,
    pub sink: Arc<dyn EventSink>,
    pub index: Arc<crate::index::IndexService>,
    pub connectors: Arc<crate::connectors::ConnectorRegistry>,
}

pub struct CurrentTime;

#[async_trait]
impl Tool for CurrentTime {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "current_time".into(),
            description: "Returns the current UTC date and time as an ISO-8601 string.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    fn card_mode(&self) -> CardMode {
        // A read-only utility: a compact line in the Conductor, a small linked source node only if consumed.
        CardMode::OnConsume
    }

    fn card(&self, i: &CardInput<'_>) -> CardDraft {
        let iso = i.output.trim().to_string();
        CardDraft {
            kind: "tool.current_time".into(),
            title: "Current time".into(),
            data: json!({ "iso": iso }),
            exports: vec![Export { pointer: "/iso".into(), value: iso }],
            ..Default::default()
        }
    }

    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<String, ToolError> {
        let secs = crate::db::now_secs();
        let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
        // Civil-from-days (Howard Hinnant).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
        Ok(format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60))
    }
}

/// The Slice 2 registry: only the harmless demo tool (kept for tests that need no workspace).
pub fn default_registry() -> ToolRegistry {
    let mut r = ToolRegistry::new();
    r.register(Arc::new(CurrentTime));
    r
}

/// The full registry: demo tool plus scoped file, process, verification and git tools.
pub fn registry_with(deps: ToolDeps) -> ToolRegistry {
    let mut r = default_registry();
    r.register(Arc::new(ReadFile));
    r.register(Arc::new(ListDir));
    r.register(Arc::new(crate::agent::fs_tools::ReadFileRange));
    r.register(Arc::new(crate::agent::index_tools::SearchCode { index: deps.index.clone() }));
    r.register(Arc::new(DraftEvent));
    r.register(Arc::new(WriteFile));
    r.register(Arc::new(StrReplace));
    r.register(Arc::new(RunCommand { exec: deps.exec.clone() }));
    r.register(Arc::new(RunVerify { db: deps.db.clone(), exec: deps.exec.clone(), gate: deps.gate.clone(), sink: deps.sink.clone() }));
    r.register(Arc::new(GitStatus));
    r.register(Arc::new(GitDiff));
    r.register(Arc::new(GitCommit));
    r.register(Arc::new(crate::agent::github_tools::GithubListIssues { conn: deps.connectors.clone() }));
    r.register(Arc::new(crate::agent::github_tools::GithubGetIssue { conn: deps.connectors.clone() }));
    r.register(Arc::new(crate::agent::github_tools::GithubGetPr { conn: deps.connectors.clone() }));
    r.register(Arc::new(crate::agent::github_tools::GithubComment { conn: deps.connectors.clone() }));
    r.register(Arc::new(crate::agent::issue_tools::SearchIssues { db: deps.db.clone() }));
    r.register(Arc::new(crate::agent::issue_tools::GithubCreateIssues { conn: deps.connectors.clone() }));
    r.register(Arc::new(crate::agent::push_tools::GitPush { conn: deps.connectors.clone(), pusher: Arc::new(crate::agent::push_tools::RealPusher { conn: deps.connectors.clone() }) }));
    r.register(Arc::new(crate::agent::push_tools::GithubOpenPr { conn: deps.connectors.clone(), db: deps.db.clone() }));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn current_time_is_iso8601() {
        let s = CurrentTime.execute(json!({}), &ToolContext::default()).await.unwrap();
        assert_eq!(s.len(), 20);
        assert!(s.ends_with('Z') && s.as_bytes()[10] == b'T', "{s}");
        assert!(s.starts_with("202"), "{s}");
    }
}
