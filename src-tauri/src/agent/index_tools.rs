//! `search_code`: ranked search over the workspace index (Slice 4). `ToolRisk::Read`: auto-runs, audited by the
//! loop. The scope searched is the run's own: a worktree run searches its worktree's index (synced just before
//! the query, so the agent sees its own edits), a read-only run searches the main tree.

use super::{Preview, Tool, ToolContext, ToolError};
use crate::index::search::{Hit, SearchOptions};
use crate::index::{worktree_scope, IndexService, Readiness, Target};
use crate::router::types::ToolSpec;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const WAIT_BUDGET: Duration = Duration::from_secs(20);
const OUTPUT_CAP: usize = 12_000;

pub struct SearchCode {
    pub index: Arc<IndexService>,
}

pub fn target_for(ctx: &ToolContext) -> Result<Target, ToolError> {
    let ws = ctx.workspace_id.clone().ok_or_else(|| ToolError("no workspace is open".into()))?;
    let root = ctx.root.clone().ok_or_else(|| ToolError("no workspace root".into()))?;
    let root = crate::scope::Scope::new(&root).map_err(|e| ToolError(e.to_string()))?.root().to_path_buf();
    Ok(match &ctx.worktree {
        Some(w) => Target { workspace_id: ws, scope: worktree_scope(&w.id), root, label: format!("worktree {}", w.branch) },
        None => Target { workspace_id: ws.clone(), scope: ws, root, label: "main tree".into() },
    })
}

pub fn format_hits(query: &str, label: &str, hits: &[Hit], took_ms: u64, note: Option<&str>, building: Option<(usize, usize)>) -> String {
    let mut out = format!("[search_code \"{}\" | {} | {} hits | {} ms]\n", query.replace('"', "'"), label, hits.len(), took_ms);
    if let Some((d, t)) = building {
        out.push_str(&format!("[index still building ({d}/{t} files); results may be incomplete, retry shortly]\n"));
    }
    if let Some(n) = note {
        out.push_str(&format!("[note: {n}]\n"));
    }
    for (i, h) in hits.iter().enumerate() {
        let sym = if h.symbol.is_empty() { String::new() } else { format!("  {}", h.symbol) };
        out.push_str(&format!("{}. {}:{}-{}{}  ({}{})\n", i + 1, h.path, h.start_line, h.end_line, sym, h.language, if h.pinned { ", pinned" } else { "" }));
        for l in &h.snippet {
            let text: String = l.segments.iter().map(|s| s.text.as_str()).collect();
            out.push_str(&format!("  {}{:>5}| {}\n", if l.hit { ">" } else { " " }, l.no, text));
        }
        if out.len() > OUTPUT_CAP {
            out.push_str("[output cut; narrow the query or use path_prefix]\n");
            break;
        }
    }
    if hits.is_empty() {
        out.push_str("No matches. Try fewer or shorter terms, an identifier fragment (3+ characters), or a path fragment.\n");
    }
    out
}

#[async_trait]
impl Tool for SearchCode {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "search_code".into(),
            description: "Ranked full-text search of the workspace (code symbols, identifiers, paths, docs). Terms are substrings of 3+ characters, matched case-insensitively; several terms narrow the result. Returns path, line range, symbol and a snippet per hit; follow up with read_file_range.".into(),
            parameters: json!({"type":"object","properties":{
                "query":{"type":"string"},
                "limit":{"type":"integer","description":"1-30, default 10"},
                "language":{"type":"string","description":"e.g. rust, typescript, python, go, markdown"},
                "path_prefix":{"type":"string","description":"only files under this folder, e.g. src-tauri/src/router"}
            },"required":["query"]}),
        }
    }

    fn prepare(&self, args: &Value, _ctx: &ToolContext) -> Result<Preview, ToolError> {
        Ok(Preview { summary: args["query"].as_str().unwrap_or("").to_string(), detail: Value::Null })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let query = args["query"].as_str().ok_or_else(|| ToolError("query is required".into()))?.to_string();
        let target = target_for(ctx)?;
        let opts = SearchOptions {
            limit: args["limit"].as_u64().unwrap_or(10).clamp(1, 30) as usize,
            language: args["language"].as_str().map(String::from),
            path_prefix: args["path_prefix"].as_str().map(String::from),
        };
        let svc = self.index.clone();
        tokio::task::spawn_blocking(move || {
            let ready = svc.ensure_ready(&target, WAIT_BUDGET);
            let res = svc.search(&target, &query, &opts).map_err(|e| ToolError(e.to_string()))?;
            let building = match ready { Readiness::Building { done, total } => Some((done, total)), Readiness::Ready => None };
            Ok(format_hits(&query, &target.label, &res.hits, res.took_ms, res.note.as_deref(), building))
        })
        .await
        .map_err(|e| ToolError(format!("search task failed: {e}")))?
    }
}
