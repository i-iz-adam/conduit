//! GitHub issues as searchable memory: `memory_fts` rows with bucket `issue` (+ `issue_meta` next to them).
//! Ranking is the spec formula, reusing the pure pieces of the code search:
//! `BM25 (normalised) x recency decay x entity overlap boost x pinned multiplier`. No embeddings.

use super::redact::redact;
use super::search::{entity_overlap, final_score, parse_query, ScoreInput};
use crate::connectors::github::{IssueDetail, IssueSummary};
use crate::db::{Database, DbResult, IssueMeta};
use rusqlite::params;
use serde::Serialize;
use std::collections::HashMap;

const MAX_CONTENT_CHARS: usize = 20_000;
pub const MAX_FETCH_PER_SYNC: usize = 40;

/// `2026-11-02T10:00:00Z` -> unix seconds. `None` for anything else.
pub fn parse_iso8601(s: &str) -> Option<i64> {
    let b = s.trim().as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| std::str::from_utf8(&b[r]).ok()?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // days_from_civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Metadata and searchable text of an issue. Everything is redacted: the text becomes stored memory.
pub fn document(instance_id: &str, d: &IssueDetail) -> (IssueMeta, String) {
    let s = &d.summary;
    let title = redact(&s.title).into_owned();
    let mut text = format!("#{} {}\nlabels: {}\nauthor: {}\n\n{}\n", s.number, title, s.labels.join(", "), s.author, redact(&d.body));
    for c in &d.comment_list {
        text.push_str(&format!("\n{}: {}\n", c.author, redact(&c.body)));
    }
    let content: String = text.chars().take(MAX_CONTENT_CHARS).collect();
    let meta = IssueMeta {
        number: s.number as i64,
        instance_id: instance_id.to_string(),
        title,
        state: s.state.clone(),
        labels: s.labels.clone(),
        author: s.author.clone(),
        url: s.url.clone(),
        updated_at: s.updated_at.clone(),
        updated_ts: parse_iso8601(&s.updated_at).unwrap_or(0),
        ..Default::default()
    };
    (meta, content)
}

pub fn index_issue(db: &Database, workspace_id: &str, instance_id: &str, d: &IssueDetail) -> DbResult<()> {
    let (meta, content) = document(instance_id, d);
    db.issue_index(workspace_id, &meta, &content)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncPlan {
    /// Issue numbers to fetch in full (new or changed since the last sync), oldest-first not guaranteed.
    pub fetch: Vec<u64>,
    /// Indexed issues that are no longer open.
    pub remove: Vec<i64>,
    pub unchanged: usize,
    /// More changed issues than one sync fetches; the rest follow on the next sync.
    pub deferred: usize,
}

/// Pure: what a sync has to do. `listing_complete` = the open-issue listing was not cut by its limit; only then can an
/// indexed issue missing from it be treated as closed.
pub fn plan_sync(existing: &[IssueMeta], listed: &[IssueSummary], listing_complete: bool) -> SyncPlan {
    let have: HashMap<i64, &IssueMeta> = existing.iter().map(|m| (m.number, m)).collect();
    let mut plan = SyncPlan::default();
    let mut changed = vec![];
    for i in listed {
        match have.get(&(i.number as i64)) {
            Some(m) if m.updated_at == i.updated_at && m.state == i.state => plan.unchanged += 1,
            _ => changed.push(i.number),
        }
    }
    plan.deferred = changed.len().saturating_sub(MAX_FETCH_PER_SYNC);
    changed.truncate(MAX_FETCH_PER_SYNC);
    plan.fetch = changed;
    if listing_complete {
        plan.remove = existing.iter().filter(|m| !listed.iter().any(|i| i.number as i64 == m.number)).map(|m| m.number).collect();
    }
    plan
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IssueHit {
    pub number: i64,
    pub title: String,
    pub state: String,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_at: String,
    pub pinned: bool,
    pub score: f64,
    pub bm25: f64,
    pub snippet: String,
}

fn match_expr(words: &[String], joiner: &str, prefix_last: bool) -> Option<String> {
    let ws: Vec<&String> = words.iter().filter(|w| !w.is_empty()).collect();
    if ws.is_empty() {
        return None;
    }
    let n = ws.len();
    Some(ws.iter().enumerate().map(|(i, w)| if prefix_last && i + 1 == n { format!("\"{w}\"*") } else { format!("\"{w}\"") }).collect::<Vec<_>>().join(joiner))
}

/// Ranked search over the indexed issues of a workspace.
pub fn search(db: &Database, workspace_id: &str, raw_query: &str, limit: usize, state: Option<&str>, now_secs: i64) -> DbResult<Vec<IssueHit>> {
    let q = parse_query(raw_query);
    let limit = limit.clamp(1, 30);
    let metas: HashMap<i64, IssueMeta> = db.issue_meta_list(workspace_id)?.into_iter().map(|m| (m.number, m)).collect();
    // `#42` or `42` in the query names an issue directly.
    let mentioned: Vec<i64> = raw_query.split_whitespace().filter_map(|t| t.trim_start_matches('#').parse().ok()).collect();

    const SQL: &str = "SELECT source_ref, bm25(memory_fts, 0.0, 0.0, 0.0, 0.0, 5.0, 1.0) AS r, snippet(memory_fts, 5, '[', ']', '…', 14)
                       FROM memory_fts WHERE memory_fts MATCH ?1 AND workspace_id = ?2 AND bucket = 'issue' ORDER BY r LIMIT ?3";
    let run = |expr: &str| -> Vec<(i64, f64, String)> {
        let c = db.lock();
        let Ok(mut st) = c.prepare(SQL) else { return vec![] };
        st.query_map(params![expr, workspace_id, 120i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, String>(2)?)))
            .map(|rows| rows.flatten().filter_map(|(s, b, sn)| s.strip_prefix("issue:").and_then(|n| n.parse().ok()).map(|n| (n, b, sn))).collect())
            .unwrap_or_default()
    };
    let mut cands = match match_expr(&q.words, " AND ", true) {
        Some(e) => run(&e),
        None => vec![],
    };
    if cands.is_empty() && q.words.len() > 1 {
        if let Some(e) = match_expr(&q.words, " OR ", false) {
            cands = run(&e);
        }
    }
    let max = cands.iter().map(|c| -c.1).fold(0.0f64, f64::max);
    let mut hits: Vec<IssueHit> = cands
        .into_iter()
        .filter_map(|(n, raw, snip)| {
            let m = metas.get(&n)?;
            if state.map(|s| s != "all" && m.state != s).unwrap_or(false) {
                return None;
            }
            let bm25_norm = if max > 0.0 { (-raw) / max } else { 1.0 };
            let ts = if m.updated_ts > 0 { m.updated_ts } else { m.indexed_at };
            let mut overlap = entity_overlap(&q.words, &m.title, &m.labels.join(" "));
            if mentioned.contains(&n) {
                overlap += 2;
            }
            let score = final_score(&ScoreInput { bm25_norm, age_days: (now_secs - ts) as f64 / 86_400.0, entity_overlap: overlap, pinned: m.pinned });
            Some(IssueHit { number: n, title: m.title.clone(), state: m.state.clone(), labels: m.labels.clone(), url: m.url.clone(), updated_at: m.updated_at.clone(), pinned: m.pinned, score, bm25: raw, snippet: snip })
        })
        .collect();
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(b.number.cmp(&a.number)));
    hits.truncate(limit);
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::github::Comment;

    fn detail(n: u64, title: &str, body: &str, updated: &str) -> IssueDetail {
        IssueDetail {
            summary: IssueSummary { number: n, title: title.into(), state: "open".into(), labels: vec!["bug".into()], author: "sarah".into(), url: format!("https://x/{n}"), updated_at: updated.into(), ..Default::default() },
            body: body.into(),
            comment_list: vec![Comment { author: "bob".into(), body: "seen it too".into(), created_at: "t".into() }],
            comments_truncated: false,
        }
    }

    fn db_ws() -> (Database, String) {
        let d = Database::open_in_memory().unwrap();
        let ws = d.add_workspace(std::env::temp_dir().to_str().unwrap()).unwrap();
        (d, ws.id)
    }

    #[test]
    fn iso_timestamps_parse_to_unix_seconds() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601("2000-03-01T00:00:01Z"), Some(951_868_801));
        assert_eq!(parse_iso8601("2026-11-02T10:00:00Z"), Some(1_793_613_600));
        for bad in ["", "yesterday", "2026-13-01T00:00:00Z", "2026-11-02"] {
            assert_eq!(parse_iso8601(bad), None, "{bad}");
        }
    }

    #[test]
    fn documents_are_redacted_before_they_become_memory() {
        let leaked = "ghp_0123456789abcdefghijklmnopqrstuvwxyz12";
        let (meta, content) = document("inst", &detail(3, "Crash", &format!("token {leaked} in log"), "2026-11-02T10:00:00Z"));
        assert!(!content.contains(leaked) && content.contains("seen it too") && content.contains("labels: bug"));
        assert_eq!((meta.number, meta.updated_ts, meta.instance_id.as_str()), (3, 1_793_613_600, "inst"));
    }

    #[test]
    fn sync_plan_fetches_changes_removes_closed_and_never_prunes_a_truncated_listing() {
        let existing = vec![
            IssueMeta { number: 1, updated_at: "a".into(), state: "open".into(), ..Default::default() },
            IssueMeta { number: 2, updated_at: "b".into(), state: "open".into(), ..Default::default() },
            IssueMeta { number: 9, updated_at: "z".into(), state: "open".into(), ..Default::default() },
        ];
        let l = |n: u64, u: &str| IssueSummary { number: n, updated_at: u.into(), state: "open".into(), ..Default::default() };
        let listed = vec![l(1, "a"), l(2, "b2"), l(3, "c")];
        let p = plan_sync(&existing, &listed, true);
        assert_eq!((p.fetch.clone(), p.remove.clone(), p.unchanged), (vec![2, 3], vec![9], 1));
        assert!(plan_sync(&existing, &listed, false).remove.is_empty(), "a cut listing proves nothing about #9");
        let many: Vec<IssueSummary> = (100..200).map(|n| l(n, "x")).collect();
        let p = plan_sync(&[], &many, true);
        assert_eq!((p.fetch.len(), p.deferred), (MAX_FETCH_PER_SYNC, 60));
    }

    #[test]
    fn ranking_combines_bm25_recency_entity_and_pin() {
        let (d, ws) = db_ws();
        let now = 1_793_613_600 + 86_400;
        // Same text, different age (about 90 days): the fresh one wins.
        index_issue(&d, &ws, "i", &detail(1, "Database locked on startup", "the sqlite database is locked when the app starts", "2026-08-04T00:00:00Z")).unwrap();
        index_issue(&d, &ws, "i", &detail(2, "Database locked on startup", "the sqlite database is locked when the app starts", "2026-11-02T10:00:00Z")).unwrap();
        let hits = search(&d, &ws, "database locked", 5, None, now).unwrap();
        assert_eq!(hits.iter().map(|h| h.number).collect::<Vec<_>>(), [2, 1], "recency breaks the tie");

        // Pinning (x1.5) outweighs that much ageing (the recency floor is 0.6, so a pin cannot rescue a year-old issue).
        d.issue_set_pinned(&ws, 1, true).unwrap();
        let hits = search(&d, &ws, "database locked", 5, None, now).unwrap();
        assert_eq!(hits[0].number, 1);
        assert!(hits[0].pinned);

        // A title match on an identifier-like word is an entity hit; a direct #number mention is too.
        index_issue(&d, &ws, "i", &detail(7, "Router failover", "mentions quota in passing, database locked once", "2026-11-02T10:00:00Z")).unwrap();
        let hits = search(&d, &ws, "#7 database", 5, None, now).unwrap();
        assert_eq!(hits[0].number, 7, "naming the issue boosts it");

        // Stemming (porter): "locks" finds "locked"; unrelated queries and other workspaces find nothing.
        assert!(!search(&d, &ws, "locks", 5, None, now).unwrap().is_empty());
        assert!(search(&d, &ws, "kubernetes", 5, None, now).unwrap().is_empty());
        assert!(search(&d, "other-ws", "database", 5, None, now).unwrap().is_empty());
        // The OR fallback finds an issue when no single issue has every word.
        assert!(!search(&d, &ws, "failover sqlite", 5, None, now).unwrap().is_empty());
        // State filter.
        assert!(search(&d, &ws, "database", 5, Some("closed"), now).unwrap().is_empty());
    }
}
