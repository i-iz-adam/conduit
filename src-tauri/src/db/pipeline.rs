//! Issue-to-PR run rows (`issue_runs`) and indexed-issue metadata (`issue_meta`). Pure persistence: the state machine
//! lives in `pipeline`, the ranking in `index::issues`.

use super::{now_secs, Database, DbError, DbResult};
use rusqlite::{params, OptionalExtension, Row};
use serde::Serialize;
use serde_json::{json, Value};

/// Phases in which a run is (supposed to be) executing. After an app restart none of them can still be true.
pub const ACTIVE_PHASES: [&str; 8] = ["queued", "preparing", "implementing", "verifying", "committing", "pushing", "opening_pr", "addressing"];

const MAX_LOG: usize = 60;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    pub id: String,
    pub workspace_id: String,
    pub issue_number: i64,
    pub instance_id: Option<String>,
    pub trigger: String,
    pub phase: String,
    pub detail: String,
    pub title: String,
    pub branch: String,
    pub worktree_id: Option<String>,
    pub head_sha: String,
    pub pr_number: Option<i64>,
    pub pr_url: String,
    pub attempts: i64,
    pub turns: i64,
    pub rounds: i64,
    pub log: Vec<Value>,
    pub created_at: i64,
    pub updated_at: i64,
}

const COLS: &str = "id, workspace_id, issue_number, instance_id, trigger_kind, phase, detail, title, branch, worktree_id, head_sha, pr_number, pr_url, attempts, turns, rounds, log_json, created_at, updated_at";

fn row(r: &Row<'_>) -> rusqlite::Result<RunRow> {
    let log: String = r.get(16)?;
    Ok(RunRow {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        issue_number: r.get(2)?,
        instance_id: r.get(3)?,
        trigger: r.get(4)?,
        phase: r.get(5)?,
        detail: r.get(6)?,
        title: r.get(7)?,
        branch: r.get(8)?,
        worktree_id: r.get(9)?,
        head_sha: r.get(10)?,
        pr_number: r.get(11)?,
        pr_url: r.get(12)?,
        attempts: r.get(13)?,
        turns: r.get(14)?,
        rounds: r.get(15)?,
        log: serde_json::from_str(&log).unwrap_or_default(),
        created_at: r.get(17)?,
        updated_at: r.get(18)?,
    })
}

/// Fields to change on a run; `None` leaves a column alone. `worktree_id: Some(None)` clears it.
#[derive(Debug, Default, Clone)]
pub struct RunPatch {
    pub phase: Option<String>,
    pub detail: Option<String>,
    pub title: Option<String>,
    pub branch: Option<String>,
    pub worktree_id: Option<Option<String>>,
    pub head_sha: Option<String>,
    pub pr: Option<(i64, String)>,
    pub attempts: Option<i64>,
    pub turns: Option<i64>,
    pub rounds: Option<i64>,
    pub instance_id: Option<String>,
}

impl RunPatch {
    pub fn phase(phase: &str, detail: &str) -> Self {
        Self { phase: Some(phase.into()), detail: Some(detail.into()), ..Default::default() }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct IssueMeta {
    pub number: i64,
    pub instance_id: String,
    pub title: String,
    pub state: String,
    pub labels: Vec<String>,
    pub author: String,
    pub url: String,
    pub updated_at: String,
    pub updated_ts: i64,
    pub indexed_at: i64,
    pub pinned: bool,
}

const META_COLS: &str = "number, instance_id, title, state, labels_json, author, url, updated_at, updated_ts, indexed_at, pinned";

fn meta_row(r: &Row<'_>) -> rusqlite::Result<IssueMeta> {
    let labels: String = r.get(4)?;
    Ok(IssueMeta {
        number: r.get(0)?,
        instance_id: r.get(1)?,
        title: r.get(2)?,
        state: r.get(3)?,
        labels: serde_json::from_str(&labels).unwrap_or_default(),
        author: r.get(5)?,
        url: r.get(6)?,
        updated_at: r.get(7)?,
        updated_ts: r.get(8)?,
        indexed_at: r.get(9)?,
        pinned: r.get::<_, i64>(10)? != 0,
    })
}

impl Database {
    // ------------------------------------------------------------------ runs

    /// Finds or creates the run for this issue. `true` = newly created. Never creates a second row for one issue.
    pub fn run_ensure(&self, workspace_id: &str, issue: i64, instance_id: Option<&str>, trigger: &str, title: &str) -> DbResult<(RunRow, bool)> {
        let c = self.lock();
        let now = now_secs();
        let n = c.execute(
            "INSERT OR IGNORE INTO issue_runs (id, workspace_id, issue_number, instance_id, trigger_kind, phase, detail, title, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,'queued','Waiting for its turn',?6,?7,?7)",
            params![uuid::Uuid::new_v4().to_string(), workspace_id, issue, instance_id, trigger, title, now],
        )?;
        let r = c.query_row(&format!("SELECT {COLS} FROM issue_runs WHERE workspace_id=?1 AND issue_number=?2"), params![workspace_id, issue], row)?;
        Ok((r, n > 0))
    }

    pub fn run_get(&self, id: &str) -> DbResult<Option<RunRow>> {
        Ok(self.lock().query_row(&format!("SELECT {COLS} FROM issue_runs WHERE id=?1"), [id], row).optional()?)
    }

    pub fn run_for_issue(&self, workspace_id: &str, issue: i64) -> DbResult<Option<RunRow>> {
        Ok(self.lock().query_row(&format!("SELECT {COLS} FROM issue_runs WHERE workspace_id=?1 AND issue_number=?2"), params![workspace_id, issue], row).optional()?)
    }

    pub fn run_for_pr(&self, workspace_id: &str, pr: i64) -> DbResult<Option<RunRow>> {
        Ok(self.lock().query_row(&format!("SELECT {COLS} FROM issue_runs WHERE workspace_id=?1 AND pr_number=?2"), params![workspace_id, pr], row).optional()?)
    }

    pub fn run_list(&self, workspace_id: &str) -> DbResult<Vec<RunRow>> {
        let c = self.lock();
        let mut st = c.prepare(&format!("SELECT {COLS} FROM issue_runs WHERE workspace_id=?1 ORDER BY updated_at DESC, issue_number DESC"))?;
        let rows = st.query_map([workspace_id], row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn run_patch(&self, id: &str, p: &RunPatch) -> DbResult<RunRow> {
        let c = self.lock();
        let cur = c.query_row(&format!("SELECT {COLS} FROM issue_runs WHERE id=?1"), [id], row).optional()?.ok_or_else(|| DbError::Invalid(format!("unknown run {id}")))?;
        let (pr_n, pr_u) = match &p.pr {
            Some((n, u)) => (Some(*n), u.clone()),
            None => (cur.pr_number, cur.pr_url.clone()),
        };
        let wt = match &p.worktree_id {
            Some(w) => w.clone(),
            None => cur.worktree_id.clone(),
        };
        c.execute(
            "UPDATE issue_runs SET phase=?2, detail=?3, title=?4, branch=?5, worktree_id=?6, head_sha=?7, pr_number=?8, pr_url=?9,
                 attempts=?10, turns=?11, rounds=?12, instance_id=?13, updated_at=?14 WHERE id=?1",
            params![
                id,
                p.phase.clone().unwrap_or(cur.phase),
                p.detail.clone().unwrap_or(cur.detail),
                p.title.clone().unwrap_or(cur.title),
                p.branch.clone().unwrap_or(cur.branch),
                wt,
                p.head_sha.clone().unwrap_or(cur.head_sha),
                pr_n,
                pr_u,
                p.attempts.unwrap_or(cur.attempts),
                p.turns.unwrap_or(cur.turns),
                p.rounds.unwrap_or(cur.rounds),
                p.instance_id.clone().or(cur.instance_id),
                now_secs()
            ],
        )?;
        Ok(c.query_row(&format!("SELECT {COLS} FROM issue_runs WHERE id=?1"), [id], row)?)
    }

    /// Appends one line to the run's short activity log (the newest `MAX_LOG` lines are kept).
    pub fn run_log(&self, id: &str, msg: &str) -> DbResult<()> {
        let c = self.lock();
        let cur: Option<String> = c.query_row("SELECT log_json FROM issue_runs WHERE id=?1", [id], |r| r.get(0)).optional()?;
        let Some(cur) = cur else { return Ok(()) };
        let mut v: Vec<Value> = serde_json::from_str(&cur).unwrap_or_default();
        v.push(json!({ "ts": now_secs(), "msg": msg.chars().take(300).collect::<String>() }));
        if v.len() > MAX_LOG {
            let cut = v.len() - MAX_LOG;
            v.drain(..cut);
        }
        c.execute("UPDATE issue_runs SET log_json=?2, updated_at=?3 WHERE id=?1", params![id, serde_json::to_string(&v).unwrap_or_else(|_| "[]".into()), now_secs()])?;
        Ok(())
    }

    /// App start: whatever was running when the app closed cannot still be running. They become `interrupted`
    /// (the person resumes them; nothing restarts on its own, so a crash loop cannot burn quota).
    pub fn run_interrupt_active(&self) -> DbResult<usize> {
        let list = ACTIVE_PHASES.iter().map(|p| format!("'{p}'")).collect::<Vec<_>>().join(",");
        Ok(self.lock().execute(
            &format!("UPDATE issue_runs SET phase='interrupted', detail='Conduit was closed while this was running. Resume continues where it stopped.', updated_at=?1 WHERE phase IN ({list})"),
            [now_secs()],
        )?)
    }

    pub fn run_delete(&self, id: &str) -> DbResult<()> {
        self.lock().execute("DELETE FROM issue_runs WHERE id=?1", [id])?;
        Ok(())
    }

    // ------------------------------------------------------------------ indexed issues

    pub fn issue_meta_get(&self, workspace_id: &str, number: i64) -> DbResult<Option<IssueMeta>> {
        Ok(self.lock().query_row(&format!("SELECT {META_COLS} FROM issue_meta WHERE workspace_id=?1 AND number=?2"), params![workspace_id, number], meta_row).optional()?)
    }

    pub fn issue_meta_list(&self, workspace_id: &str) -> DbResult<Vec<IssueMeta>> {
        let c = self.lock();
        let mut st = c.prepare(&format!("SELECT {META_COLS} FROM issue_meta WHERE workspace_id=?1 ORDER BY number DESC"))?;
        let rows = st.query_map([workspace_id], meta_row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Writes the memory row (bucket `issue`) and its metadata in one transaction. The pin flag survives a re-index.
    pub fn issue_index(&self, workspace_id: &str, m: &IssueMeta, content: &str) -> DbResult<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        let sref = format!("issue:{}", m.number);
        tx.execute("DELETE FROM memory_fts WHERE workspace_id = ?1 AND source_ref = ?2", params![workspace_id, sref])?;
        tx.execute(
            "INSERT INTO memory_fts (workspace_id, bucket, source_ref, instance_id, title, content) VALUES (?1,'issue',?2,?3,?4,?5)",
            params![workspace_id, sref, m.instance_id, m.title, content],
        )?;
        tx.execute(
            "INSERT INTO issue_meta (workspace_id, number, instance_id, title, state, labels_json, author, url, updated_at, updated_ts, indexed_at, pinned)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,0)
             ON CONFLICT(workspace_id, number) DO UPDATE SET instance_id=excluded.instance_id, title=excluded.title, state=excluded.state,
                 labels_json=excluded.labels_json, author=excluded.author, url=excluded.url, updated_at=excluded.updated_at,
                 updated_ts=excluded.updated_ts, indexed_at=excluded.indexed_at",
            params![workspace_id, m.number, m.instance_id, m.title, m.state, serde_json::to_string(&m.labels).unwrap_or_else(|_| "[]".into()), m.author, m.url, m.updated_at, m.updated_ts, now_secs()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn issue_unindex(&self, workspace_id: &str, number: i64) -> DbResult<()> {
        let mut c = self.lock();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM memory_fts WHERE workspace_id = ?1 AND source_ref = ?2 AND bucket = 'issue'", params![workspace_id, format!("issue:{number}")])?;
        tx.execute("DELETE FROM issue_meta WHERE workspace_id=?1 AND number=?2", params![workspace_id, number])?;
        tx.commit()?;
        Ok(())
    }

    pub fn issue_set_pinned(&self, workspace_id: &str, number: i64, pinned: bool) -> DbResult<bool> {
        Ok(self.lock().execute("UPDATE issue_meta SET pinned=?3 WHERE workspace_id=?1 AND number=?2", params![workspace_id, number, pinned as i64])? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_ws() -> (Database, String) {
        let d = Database::open_in_memory().unwrap();
        let ws = d.add_workspace(std::env::temp_dir().to_str().unwrap()).unwrap();
        (d, ws.id)
    }

    #[test]
    fn one_run_per_issue_and_patching_keeps_untouched_fields() {
        let (d, ws) = db_ws();
        let (a, created) = d.run_ensure(&ws, 42, Some("inst"), "manual", "Fix it").unwrap();
        assert!(created && a.phase == "queued" && a.pr_number.is_none());
        let (b, again) = d.run_ensure(&ws, 42, None, "label", "other title").unwrap();
        assert!(!again, "a second assignment finds the same run");
        assert_eq!((b.id.as_str(), b.trigger.as_str(), b.title.as_str()), (a.id.as_str(), "manual", "Fix it"));

        let p = d.run_patch(&a.id, &RunPatch { pr: Some((7, "https://x/pull/7".into())), phase: Some("done".into()), ..Default::default() }).unwrap();
        assert_eq!((p.pr_number, p.phase.as_str(), p.title.as_str(), p.instance_id.as_deref()), (Some(7), "done", "Fix it", Some("inst")));
        assert_eq!(d.run_for_pr(&ws, 7).unwrap().unwrap().id, a.id);
        assert!(d.run_patch("nope", &RunPatch::default()).is_err());
    }

    #[test]
    fn restart_marks_only_active_runs_interrupted() {
        let (d, ws) = db_ws();
        let (a, _) = d.run_ensure(&ws, 1, None, "manual", "a").unwrap();
        let (b, _) = d.run_ensure(&ws, 2, None, "manual", "b").unwrap();
        let (c, _) = d.run_ensure(&ws, 3, None, "manual", "c").unwrap();
        d.run_patch(&a.id, &RunPatch::phase("verifying", "x")).unwrap();
        d.run_patch(&b.id, &RunPatch::phase("done", "x")).unwrap();
        d.run_patch(&c.id, &RunPatch::phase("attention", "x")).unwrap();
        assert_eq!(d.run_interrupt_active().unwrap(), 1);
        let ph = |id: &str| d.run_get(id).unwrap().unwrap().phase;
        assert_eq!((ph(&a.id).as_str(), ph(&b.id).as_str(), ph(&c.id).as_str()), ("interrupted", "done", "attention"));
    }

    #[test]
    fn log_is_capped_and_workspace_delete_cascades() {
        let (d, ws) = db_ws();
        let (a, _) = d.run_ensure(&ws, 1, None, "manual", "a").unwrap();
        for i in 0..80 {
            d.run_log(&a.id, &format!("line {i}")).unwrap();
        }
        let log = d.run_get(&a.id).unwrap().unwrap().log;
        assert_eq!(log.len(), MAX_LOG);
        assert_eq!(log.last().unwrap()["msg"], "line 79");
        assert!(d.run_ensure("no-such-ws", 1, None, "manual", "x").is_err(), "foreign key enforced");
    }

    #[test]
    fn issue_index_roundtrip_keeps_the_pin_and_unindex_removes_both_rows() {
        let (d, ws) = db_ws();
        let m = IssueMeta { number: 5, instance_id: "i".into(), title: "Crash on startup".into(), state: "open".into(), labels: vec!["bug".into()], author: "a".into(), url: "u".into(), updated_at: "2026-01-01T00:00:00Z".into(), updated_ts: 1, ..Default::default() };
        d.issue_index(&ws, &m, "the app crashes when the database is locked").unwrap();
        assert!(d.issue_set_pinned(&ws, 5, true).unwrap());
        d.issue_index(&ws, &IssueMeta { title: "Crash on startup (edited)".into(), ..m.clone() }, "edited body mentions locked database").unwrap();
        let got = d.issue_meta_get(&ws, 5).unwrap().unwrap();
        assert!(got.pinned, "re-indexing must not unpin");
        assert_eq!((got.title.as_str(), got.labels.clone()), ("Crash on startup (edited)", vec!["bug".to_string()]));
        assert_eq!(d.search_memory(&ws, "locked", Some("issue"), 5).unwrap().len(), 1, "one memory row, not two");
        d.issue_unindex(&ws, 5).unwrap();
        assert!(d.issue_meta_get(&ws, 5).unwrap().is_none());
        assert!(d.search_memory(&ws, "locked", Some("issue"), 5).unwrap().is_empty());
        assert!(!d.issue_set_pinned(&ws, 5, true).unwrap());
    }
}
