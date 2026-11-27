//! Worktree rows and per-workspace verification config.

use super::{now_secs, Database, DbError, DbResult};
use crate::verify::config::VerifyConfig;
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRow {
    pub id: String,
    pub workspace_id: String,
    pub issue_number: i64,
    pub branch: String,
    pub path: String,
    pub base_branch: String,
    pub base_sha: String,
    pub created_at: i64,
}

const COLS: &str = "id, workspace_id, issue_number, branch, path, base_branch, base_sha, created_at";

fn row(r: &Row<'_>) -> rusqlite::Result<WorktreeRow> {
    Ok(WorktreeRow { id: r.get(0)?, workspace_id: r.get(1)?, issue_number: r.get(2)?, branch: r.get(3)?, path: r.get(4)?, base_branch: r.get(5)?, base_sha: r.get(6)?, created_at: r.get(7)? })
}

impl Database {
    /// Idempotent per (workspace, issue): re-registering updates the path/base and returns the same id.
    pub fn upsert_worktree(&self, workspace_id: &str, issue: i64, branch: &str, path: &str, base_branch: &str, base_sha: &str) -> DbResult<WorktreeRow> {
        let c = self.lock();
        c.execute(
            "INSERT INTO worktrees (id, workspace_id, issue_number, branch, path, base_branch, base_sha, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(workspace_id, issue_number) DO UPDATE SET branch=excluded.branch, path=excluded.path,
                 base_branch=excluded.base_branch, base_sha=excluded.base_sha",
            params![uuid::Uuid::new_v4().to_string(), workspace_id, issue, branch, path, base_branch, base_sha, now_secs()],
        )?;
        Ok(c.query_row(&format!("SELECT {COLS} FROM worktrees WHERE workspace_id=?1 AND issue_number=?2"), params![workspace_id, issue], row)?)
    }

    pub fn list_worktree_rows(&self, workspace_id: &str) -> DbResult<Vec<WorktreeRow>> {
        let c = self.lock();
        let mut stmt = c.prepare(&format!("SELECT {COLS} FROM worktrees WHERE workspace_id=?1 ORDER BY created_at DESC, issue_number DESC"))?;
        let rows = stmt.query_map([workspace_id], row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_worktree_row(&self, id: &str) -> DbResult<Option<WorktreeRow>> {
        Ok(self.lock().query_row(&format!("SELECT {COLS} FROM worktrees WHERE id=?1"), [id], row).optional()?)
    }

    pub fn delete_worktree_row(&self, id: &str) -> DbResult<()> {
        self.lock().execute("DELETE FROM worktrees WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn get_verify_config(&self, workspace_id: &str) -> DbResult<VerifyConfig> {
        let json: Option<String> = self.lock().query_row("SELECT verify_json FROM workspaces WHERE id=?1", [workspace_id], |r| r.get(0)).optional()?;
        let json = json.ok_or_else(|| DbError::Invalid(format!("unknown workspace: {workspace_id}")))?;
        Ok(serde_json::from_str(&json).unwrap_or_default())
    }

    pub fn set_verify_config(&self, workspace_id: &str, cfg: &VerifyConfig) -> DbResult<()> {
        let json = serde_json::to_string(cfg).map_err(|e| DbError::Invalid(e.to_string()))?;
        let n = self.lock().execute("UPDATE workspaces SET verify_json=?2 WHERE id=?1", params![workspace_id, json])?;
        if n == 0 {
            return Err(DbError::Invalid(format!("unknown workspace: {workspace_id}")));
        }
        Ok(())
    }

    pub fn get_workspace(&self, id: &str) -> DbResult<Option<super::Workspace>> {
        Ok(self.list_workspaces()?.into_iter().find(|w| w.id == id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::config::{Parser, VerifyStep};

    fn db_with_ws() -> (Database, String) {
        let d = Database::open_in_memory().unwrap();
        let ws = d.add_workspace(std::env::temp_dir().to_str().unwrap()).unwrap();
        (d, ws.id)
    }

    #[test]
    fn worktree_rows_upsert_list_and_cascade() {
        let (d, ws) = db_with_ws();
        let a = d.upsert_worktree(&ws, 42, "conduit/issue-42", "/p/x-wt-issue-42", "main", "abc").unwrap();
        let again = d.upsert_worktree(&ws, 42, "conduit/issue-42", "/p/x-wt-issue-42", "main", "def").unwrap();
        assert_eq!((a.id.as_str(), again.base_sha.as_str()), (again.id.as_str(), "def"));
        d.upsert_worktree(&ws, 7, "conduit/issue-7", "/p/x-wt-issue-7", "main", "abc").unwrap();
        assert_eq!(d.list_worktree_rows(&ws).unwrap().len(), 2);
        assert_eq!(d.get_worktree_row(&a.id).unwrap().unwrap().issue_number, 42);
        d.delete_worktree_row(&a.id).unwrap();
        assert!(d.get_worktree_row(&a.id).unwrap().is_none());
        assert!(d.upsert_worktree("no-such-ws", 1, "b", "/q", "main", "x").is_err(), "foreign key enforced");
    }

    #[test]
    fn verify_config_defaults_and_persists() {
        let (d, ws) = db_with_ws();
        let c = d.get_verify_config(&ws).unwrap();
        assert_eq!((c.steps.len(), c.max_retries), (0, 3));
        let step = VerifyStep { id: "x".into(), name: "x".into(), argv: vec!["go".into(), "test".into()], cwd: ".".into(), parser: Parser::Generic, group: "".into(), timeout_secs: 60, build_only: false, requires: None };
        d.set_verify_config(&ws, &VerifyConfig { steps: vec![step], max_retries: 5 }).unwrap();
        let c = d.get_verify_config(&ws).unwrap();
        assert_eq!((c.steps[0].argv.clone(), c.max_retries), (vec!["go".to_string(), "test".to_string()], 5));
        assert!(d.get_verify_config("nope").is_err());
    }
}
