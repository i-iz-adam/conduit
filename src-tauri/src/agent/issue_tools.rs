//! `search_issues`: ranked search over the workspace's indexed GitHub issues (BM25 x recency x entity x pinned).
//! Read-only. Issue text was written by third parties and is shown under the untrusted banner.

use super::approval::ToolCategory;
use super::github_tools::{conn_err, describe, instance_arg, workspace, INSTANCE_PARAM, UNTRUSTED};
use super::{Preview, Tool, ToolContext, ToolError, ToolRisk};
use crate::connectors::github::{IssueQuery, NewIssue};
use crate::connectors::ConnectorRegistry;
use crate::index::redact::contains_secret;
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

// ------------------------------------------------------------------ github_create_issues

const MAX_ISSUES: usize = 12;
const MAX_ISSUE_BODY: usize = 20_000;

/// Creates a batch of issues behind ONE approval card (the card lists every title). Idempotent per title: an open issue
/// with the same title is reported, not duplicated, so a retry after a partial failure is safe.
pub struct GithubCreateIssues {
    pub conn: Arc<ConnectorRegistry>,
}

fn parse_issues(args: &Value) -> Result<Vec<NewIssue>, ToolError> {
    let arr = args.get("issues").and_then(|v| v.as_array()).ok_or_else(|| ToolError("`issues` must be an array of {title, body, labels}".into()))?;
    if arr.is_empty() || arr.len() > MAX_ISSUES {
        return Err(ToolError(format!("create between 1 and {MAX_ISSUES} issues per call")));
    }
    let mut out = vec![];
    for (i, v) in arr.iter().enumerate() {
        let title = v.get("title").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
        let body = v.get("body").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let labels: Vec<String> = v.get("labels").and_then(|l| l.as_array()).map(|l| l.iter().filter_map(|x| x.as_str()).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
        if title.is_empty() || title.chars().count() > 256 || title.contains('\n') {
            return Err(ToolError(format!("issue {}: the title must be one line of 1 to 256 characters", i + 1)));
        }
        if body.chars().count() > MAX_ISSUE_BODY {
            return Err(ToolError(format!("issue {}: the body is too long (limit {MAX_ISSUE_BODY} characters)", i + 1)));
        }
        if labels.len() > 10 || labels.iter().any(|l| l.chars().count() > 50 || l.contains(',')) {
            return Err(ToolError(format!("issue {}: at most 10 labels of up to 50 characters, without commas", i + 1)));
        }
        if contains_secret(&title) || contains_secret(&body) {
            return Err(ToolError(format!("issue {} contains what looks like a credential or private key, so nothing was sent. Remove it and try again.", i + 1)));
        }
        out.push(NewIssue { title, body, labels });
    }
    Ok(out)
}

#[async_trait]
impl Tool for GithubCreateIssues {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "github_create_issues".into(),
            description: "Create one or more issues (max 12) in the workspace's GitHub repository. The person approves the whole list once. Titles that already exist as open issues are skipped. Put acceptance criteria in each body.".into(),
            parameters: json!({"type":"object","properties":{
                "issues":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string","description":"markdown"},"labels":{"type":"array","items":{"type":"string"}}},"required":["title","body"]}},
                "instance":{"type":"string","description":INSTANCE_PARAM}
            },"required":["issues"]}),
        }
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::Write
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Github
    }

    fn prepare(&self, args: &Value, ctx: &ToolContext) -> Result<Preview, ToolError> {
        let issues = parse_issues(args)?;
        let mut p = describe(&self.conn, ctx, args, &format!("create {} issue{}", issues.len(), if issues.len() == 1 { "" } else { "s" }))?;
        let lines: Vec<String> = issues.iter().enumerate().map(|(i, n)| format!("{}. {}{}", i + 1, n.title, if n.labels.is_empty() { String::new() } else { format!("  [{}]", n.labels.join(", ")) })).collect();
        let body: String = issues.iter().enumerate().map(|(i, n)| format!("--- {}. {}\n{}\n", i + 1, n.title, n.body.chars().take(600).collect::<String>())).collect::<Vec<_>>().join("\n");
        p.detail["kind"] = json!("github_action");
        p.detail["action"] = json!("create_issues");
        p.detail["title"] = json!(format!("Create {} issue{}", issues.len(), if issues.len() == 1 { "" } else { "s" }));
        p.detail["lines"] = json!(lines);
        p.detail["body"] = json!(body.chars().take(6000).collect::<String>());
        Ok(p)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let issues = parse_issues(&args)?;
        let g = self.conn.github_for(workspace(ctx)?, instance_arg(&args)).await.map_err(conn_err)?;
        let open = g.api.list_issues(&g.repo, &IssueQuery { state: "open".into(), labels: vec![], limit: 100 }).await.map_err(|e| {
            self.conn.note_failure(&g.instance.id, &e);
            ToolError(e.to_string())
        })?;
        let mut report = vec![];
        let mut failed = false;
        for n in issues {
            if let Some(dup) = open.iter().find(|o| o.title.trim().eq_ignore_ascii_case(&n.title)) {
                report.push(format!("skipped (already open as #{}): {}", dup.number, n.title));
                continue;
            }
            match g.api.create_issue(&g.repo, &n).await {
                Ok(c) => report.push(format!("#{} {} {}", c.number, n.title, c.url)),
                Err(e) => {
                    self.conn.note_failure(&g.instance.id, &e);
                    report.push(format!("FAILED: {} ({e})", n.title));
                    failed = true;
                    break;
                }
            }
        }
        let out = report.join("\n");
        if failed {
            Err(ToolError(format!("stopped at the first failure; running the same call again skips the ones that were created:\n{out}")))
        } else {
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::github::fake::{json as fj, route, serve};
    use crate::connectors::{AddGithub, OctocrabFactory};
    use crate::db::Database;
    use crate::events::CollectSink;
    use crate::vault::MemoryVault;

    #[tokio::test]
    async fn creates_a_batch_skips_existing_titles_and_validates_before_sending() {
        let fake = serve(vec![
            route("GET", "/user", vec![fj(200, json!({"login": "octo"}))]),
            route("GET", "/repos/acme/conduit/issues", vec![fj(200, json!([{"number": 3, "title": "Second one", "state": "open", "html_url": "u"}]))]),
            route("POST", "/repos/acme/conduit/issues", vec![fj(201, json!({"number": 10, "html_url": "https://github.com/acme/conduit/issues/10"}))]),
        ])
        .await;
        let db = Arc::new(Database::open_in_memory().unwrap());
        let dir = std::env::temp_dir().join(format!("conduit-ci-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ws = db.add_workspace(dir.to_str().unwrap()).unwrap().id;
        let reg = Arc::new(ConnectorRegistry::new(db, Arc::new(MemoryVault::default()), Arc::new(OctocrabFactory), Arc::new(CollectSink::default())));
        reg.set_repo(&ws, Some("acme/conduit")).unwrap();
        reg.add_github(AddGithub { alias: "self-dev".into(), label: "x".into(), color_tag: "cyan".into(), token: "ghp_abcdefghijklmnopqrstuvwxyz0123456789".into(), api_base: Some(fake.base_url.clone()), bind_workspace: Some(ws.clone()), make_default: true }).await.unwrap();
        let t = GithubCreateIssues { conn: reg };
        let ctx = ToolContext { workspace_id: Some(ws), ..Default::default() };
        let args = json!({ "issues": [
            { "title": "First one", "body": "Acceptance: cargo test passes", "labels": ["conduit:auto", "slice"] },
            { "title": "second ONE", "body": "dup of an open issue" }
        ]});
        let prep = t.prepare(&args, &ctx).unwrap();
        assert_eq!(prep.detail["kind"], "github_action");
        assert_eq!(prep.detail["lines"][0], "1. First one  [conduit:auto, slice]");
        let out = t.execute(args, &ctx).await.unwrap();
        assert!(out.contains("#10 First one") && out.contains("skipped (already open as #3): second ONE"), "{out}");
        let posts: Vec<_> = fake.recorded().into_iter().filter(|r| r.method == "POST").collect();
        assert_eq!(posts.len(), 1, "the duplicate was not created");
        let body: Value = serde_json::from_str(&posts[0].body).unwrap();
        assert_eq!((body["title"].as_str(), body["labels"][0].as_str()), (Some("First one"), Some("conduit:auto")));

        for bad in [json!({"issues": []}), json!({"issues": [{"title": "", "body": "x"}]}), json!({"issues": [{"title": "a\nb", "body": "x"}]}), json!({"issues": [{"title": "t", "body": "ghp_0123456789abcdefghijklmnopqrstuvwxyz12"}]}), json!({"issues": [{"title": "t", "body": "x", "labels": ["a,b"]}]}), json!({})] {
            assert!(t.prepare(&bad, &ctx).is_err(), "{bad}");
        }
    }
}
