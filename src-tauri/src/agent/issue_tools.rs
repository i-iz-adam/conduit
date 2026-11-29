//! `search_issues`: ranked search over the workspace's indexed GitHub issues (BM25 x recency x entity x pinned).
//! Read-only. Issue text was written by third parties and is shown under the untrusted banner.

use super::github_tools::{workspace, UNTRUSTED};
use super::{Preview, Tool, ToolContext, ToolError};
use crate::db::Database;
use crate::index::issues::search;
use crate::router::types::ToolSpec;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

pub struct SearchIssues {
    pub db: Arc<Database>,
}

#[async_trait]
impl Tool for SearchIssues {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "search_issues".into(),
            description: "Ranked full-text search of the workspace's indexed GitHub issues (title, body, comments). Use it to find related or duplicate issues and earlier decisions. Mention `#42` to look for a specific issue. Then read one with github_get_issue.".into(),
            parameters: json!({"type":"object","properties":{
                "query":{"type":"string"},
                "limit":{"type":"integer","description":"1-30, default 8"},
                "state":{"type":"string","enum":["open","closed","all"],"description":"default all indexed"}
            },"required":["query"]}),
        }
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(Preview { summary: args["query"].as_str().unwrap_or("").to_string(), detail: Value::Null })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let ws = workspace(ctx)?.to_string();
        let query = args["query"].as_str().ok_or_else(|| ToolError("query is required".into()))?.to_string();
        let limit = args["limit"].as_u64().unwrap_or(8) as usize;
        let state = args["state"].as_str().map(str::to_string);
        let db = self.db.clone();
        let hits = tokio::task::spawn_blocking(move || search(&db, &ws, &query, limit, state.as_deref(), crate::db::now_secs()))
            .await
            .map_err(|e| ToolError(format!("search task failed: {e}")))?
            .map_err(|e| ToolError(e.to_string()))?;
        if hits.is_empty() {
            return Ok("No indexed issues matched. The index only knows issues that were synced (Connections > Sync issues, or the autopilot); github_list_issues reads GitHub directly.".into());
        }
        let mut out = format!("{UNTRUSTED}\n{} issue hits:\n", hits.len());
        for h in &hits {
            out.push_str(&format!("#{} ({}){} {} [{}] score {:.2}\n   {}\n", h.number, h.state, if h.pinned { " pinned" } else { "" }, h.title, h.labels.join(", "), h.score, h.snippet.replace('\n', " ")));
        }
        Ok(out)
    }
}
