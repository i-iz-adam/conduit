//! Search over the code (trigram) and prose (porter) indexes.
//!
//! Safety: user and model text never reaches FTS5 as syntax. Every term becomes a quoted phrase (`"` doubled),
//! so `AND`, `NEAR(`, `col:x`, `*`, unbalanced quotes and control characters are just literals.
//!
//! Ranking: `score = bm25_norm x RecencyDecay x EntityOverlapBoost x PinnedMultiplier` (spec section 5). BM25 is
//! normalised to the best hit of its own list (code and prose use different tokenizers, so raw values are not
//! comparable); the other three factors are in `final_score`, a pure function with its own tests.

use crate::db::{Database, DbResult};
use crate::index::redact::redact;
use rusqlite::params;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

pub const MAX_TERMS: usize = 12;
pub const MAX_TERM_CHARS: usize = 80;
pub const PER_FILE_CAP: usize = 2;
pub const RECENCY_HALF_LIFE_DAYS: f64 = 90.0;
pub const RECENCY_FLOOR: f64 = 0.6;
pub const ENTITY_STEP: f64 = 0.2;
pub const PINNED_MULTIPLIER: f64 = 1.5;
/// Prose matches (stemmed, fuzzy) rank below an exact identifier/path/symbol hit of equal normalised BM25.
pub const DOC_WEIGHT: f64 = 0.85;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    /// Substrings for the trigram index (>= 3 chars).
    pub phrases: Vec<String>,
    /// Lower-case alphanumeric words for the porter index.
    pub words: Vec<String>,
    /// Terms too short for trigram matching.
    pub dropped: Vec<String>,
}

fn clean(tok: &str) -> String {
    tok.chars().filter(|c| !c.is_control()).take(MAX_TERM_CHARS).collect::<String>().replace('\\', "/")
}

pub fn parse_query(raw: &str) -> ParsedQuery {
    let mut q = ParsedQuery::default();
    let mut seen = HashSet::new();
    for tok in raw.split_whitespace().take(MAX_TERMS * 2) {
        let t = clean(tok.trim_matches(|c| c == '"' || c == '\''));
        if t.is_empty() {
            continue;
        }
        if t.chars().count() >= 3 {
            if q.phrases.len() < MAX_TERMS && seen.insert(t.to_lowercase()) {
                q.phrases.push(t.clone());
            }
        } else {
            q.dropped.push(t.clone());
        }
        for w in t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            let w = w.to_lowercase();
            if q.words.len() < MAX_TERMS * 2 && !q.words.contains(&w) {
                q.words.push(w);
            }
        }
    }
    q
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

pub fn code_match_expr(q: &ParsedQuery, joiner: &str) -> Option<String> {
    (!q.phrases.is_empty()).then(|| q.phrases.iter().map(|p| quote(p)).collect::<Vec<_>>().join(joiner))
}

pub fn prose_match_expr(q: &ParsedQuery) -> Option<String> {
    let words: Vec<&String> = q.words.iter().filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return None;
    }
    let n = words.len();
    Some(words.iter().enumerate().map(|(i, w)| if i + 1 == n { format!("{}*", quote(w)) } else { quote(w) }).collect::<Vec<_>>().join(" AND "))
}

// ------------------------------------------------------------------ scoring (pure)

pub fn recency_decay(age_days: f64) -> f64 {
    RECENCY_FLOOR + (1.0 - RECENCY_FLOOR) * 0.5f64.powf(age_days.max(0.0) / RECENCY_HALF_LIFE_DAYS)
}

pub fn entity_boost(overlap: usize) -> f64 {
    1.0 + ENTITY_STEP * overlap.min(3) as f64
}

pub struct ScoreInput {
    pub bm25_norm: f64,
    pub age_days: f64,
    pub entity_overlap: usize,
    pub pinned: bool,
}

pub fn final_score(i: &ScoreInput) -> f64 {
    i.bm25_norm * recency_decay(i.age_days) * entity_boost(i.entity_overlap) * if i.pinned { PINNED_MULTIPLIER } else { 1.0 }
}

/// Words of a symbol title or path: split on non-alphanumerics and camelCase boundaries.
pub fn identifier_words(s: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if !c.is_alphanumeric() {
            if !cur.is_empty() { out.insert(cur.to_lowercase()); cur.clear(); }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            out.insert(cur.to_lowercase());
            cur.clear();
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.push(c);
    }
    if !cur.is_empty() { out.insert(cur.to_lowercase()); }
    out
}

pub fn entity_overlap(query_words: &[String], symbol: &str, path: &str) -> usize {
    let mut ids = identifier_words(symbol);
    ids.extend(identifier_words(path));
    query_words.iter().filter(|w| w.len() >= 2 && ids.contains(*w)).count()
}

// ------------------------------------------------------------------ snippets

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    pub hit: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SnippetLine {
    pub no: u32,
    pub hit: bool,
    pub segments: Vec<Seg>,
}

fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

fn highlight(line: &str, terms: &[String]) -> Vec<Seg> {
    let lower = line.to_ascii_lowercase();
    let mut ranges: Vec<(usize, usize)> = vec![];
    for t in terms.iter().filter(|t| !t.is_empty()) {
        let t = t.to_ascii_lowercase();
        let mut from = 0;
        while let Some(p) = lower[from..].find(&t) {
            ranges.push((from + p, from + p + t.len()));
            from += p + t.len().max(1);
        }
    }
    ranges.sort();
    let mut merged: Vec<(usize, usize)> = vec![];
    for r in ranges {
        match merged.last_mut() {
            Some(l) if r.0 <= l.1 => l.1 = l.1.max(r.1),
            _ => merged.push(r),
        }
    }
    let mut segs = vec![];
    let mut at = 0;
    for (a, b) in merged {
        if !line.is_char_boundary(a) || !line.is_char_boundary(b) { continue; }
        if a > at { segs.push(Seg { text: line[at..a].to_string(), hit: false }); }
        segs.push(Seg { text: line[a..b].to_string(), hit: true });
        at = b;
    }
    if at < line.len() { segs.push(Seg { text: line[at..].to_string(), hit: false }); }
    if segs.is_empty() { segs.push(Seg { text: String::new(), hit: false }); }
    segs
}

/// Best-matching line of the chunk plus `ctx` lines around it. Plain text segments only (no HTML), so the UI
/// renders them as text nodes and file content can never inject markup.
pub fn build_snippet(text: &str, start_line: u32, terms: &[String], ctx: usize) -> Vec<SnippetLine> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() { return vec![]; }
    let lowered: Vec<String> = terms.iter().map(|t| t.to_ascii_lowercase()).collect();
    let mut best = (0usize, 0usize);
    for (i, l) in lines.iter().enumerate() {
        let ll = l.to_ascii_lowercase();
        let n = lowered.iter().filter(|t| !t.is_empty() && ll.contains(t.as_str())).count();
        if n > best.1 { best = (i, n); }
    }
    let a = best.0.saturating_sub(ctx);
    let b = (best.0 + ctx + 1).min(lines.len());
    (a..b)
        .map(|i| {
            let shown = truncate_chars(lines[i], 240);
            let segments = highlight(shown, terms);
            SnippetLine { no: start_line + i as u32, hit: segments.iter().any(|s| s.hit), segments }
        })
        .collect()
}

// ------------------------------------------------------------------ search

#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub limit: usize,
    pub language: Option<String>,
    pub path_prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub chunk_id: i64,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub symbol: String,
    pub language: String,
    /// `code` | `doc` | `path`
    pub kind: String,
    pub score: f64,
    pub bm25: f64,
    pub pinned: bool,
    pub snippet: Vec<SnippetLine>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub took_ms: u64,
    pub candidates: usize,
    pub note: Option<String>,
}

struct Cand {
    id: i64,
    raw: f64,
    content: String,
}

struct Meta {
    path: String,
    kind: String,
    language: String,
    symbol: String,
    start: u32,
    end: u32,
    mtime: i64,
}

fn fts_candidates(db: &Database, sql: &str, expr: &str, scope: &str, n: usize) -> Vec<Cand> {
    let c = db.lock();
    let Ok(mut st) = c.prepare(sql) else { return vec![] };
    st.query_map(params![expr, scope, n as i64], |r| Ok(Cand { id: r.get(0)?, raw: r.get(1)?, content: r.get(2)? }))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

fn meta_for(db: &Database, scope: &str, id: i64, by_mem: bool) -> Option<Meta> {
    let col = if by_mem { "c.mem_rowid" } else { "c.id" };
    let sql = format!(
        "SELECT c.rel_path, c.kind, c.language, c.symbol, c.start_line, c.end_line, f.mtime FROM file_chunks c
         JOIN indexed_files f ON f.scope = c.scope AND f.rel_path = c.rel_path WHERE {col} = ?1 AND c.scope = ?2"
    );
    db.lock()
        .query_row(&sql, params![id, scope], |r| Ok(Meta { path: r.get(0)?, kind: r.get(1)?, language: r.get(2)?, symbol: r.get(3)?, start: r.get(4)?, end: r.get(5)?, mtime: r.get(6)? }))
        .ok()
}

pub fn search(db: &Database, workspace_id: &str, scope: &str, raw_query: &str, opts: &SearchOptions, now_ms: i64) -> DbResult<SearchResult> {
    let started = Instant::now();
    let limit = opts.limit.clamp(1, 50);
    let q = parse_query(raw_query);
    let mut res = SearchResult::default();
    if q.phrases.is_empty() && q.words.is_empty() {
        res.note = Some(if q.dropped.is_empty() { "empty query".into() } else { format!("query too short: trigram search needs at least 3 characters per term (ignored: {})", q.dropped.join(", ")) });
        return Ok(res);
    }
    if !q.dropped.is_empty() {
        res.note = Some(format!("ignored terms shorter than 3 characters: {}", q.dropped.join(", ")));
    }
    let cand_n = (limit * 8).clamp(40, 400);
    let pins: HashSet<(String, String)> = db.index_pins(workspace_id)?.into_iter().collect();
    let lang = opts.language.as_ref().map(|l| l.to_lowercase());
    let prefix = opts.path_prefix.as_ref().map(|p| crate::index::rules::normalize_rel(p)).filter(|p| !p.is_empty());
    let ci = cfg!(windows);
    let path_ok = |p: &str| match &prefix {
        None => true,
        Some(pre) => if ci { p.to_lowercase().starts_with(&pre.to_lowercase()) } else { p.starts_with(pre.as_str()) },
    };
    let term_list: Vec<String> = q.phrases.iter().cloned().chain(q.words.iter().cloned()).collect();

    // (cand, meta) per list, normalised separately.
    let mut lists: Vec<Vec<(Cand, Meta)>> = vec![];
    const CODE_SQL: &str = "SELECT rowid, bm25(code_fts, 0.0, 0.0, 6.0, 8.0, 1.0) AS r, content FROM code_fts WHERE code_fts MATCH ?1 AND workspace_id = ?2 ORDER BY r LIMIT ?3";
    const PROSE_SQL: &str = "SELECT rowid, bm25(memory_fts, 0.0, 0.0, 0.0, 0.0, 5.0, 1.0) AS r, content FROM memory_fts WHERE memory_fts MATCH ?1 AND workspace_id = ?2 AND bucket = 'doc' ORDER BY r LIMIT ?3";
    if let Some(and) = code_match_expr(&q, " AND ") {
        let mut c = fts_candidates(db, CODE_SQL, &and, scope, cand_n);
        if c.is_empty() && q.phrases.len() > 1 {
            // Nothing contains every term: fall back to any term, best-matching first.
            let or = code_match_expr(&q, " OR ").unwrap_or_default();
            let have: HashSet<i64> = c.iter().map(|x| x.id).collect();
            c.extend(fts_candidates(db, CODE_SQL, &or, scope, cand_n).into_iter().filter(|x| !have.contains(&x.id)));
        }
        lists.push(c.into_iter().filter_map(|c| meta_for(db, scope, c.id, false).map(|m| (c, m))).collect());
    }
    if let Some(expr) = prose_match_expr(&q) {
        let c = fts_candidates(db, PROSE_SQL, &expr, scope, cand_n);
        lists.push(c.into_iter().filter_map(|c| meta_for(db, scope, c.id, true).map(|m| (c, m))).collect());
    }

    let mut scored: Vec<(Hit, String)> = vec![];
    let mut seen_chunks = HashSet::new();
    for list in lists {
        res.candidates += list.len();
        let max = list.iter().map(|(c, _)| -c.raw).fold(0.0f64, f64::max);
        for (c, m) in list {
            if lang.as_ref().map(|l| m.language.to_lowercase() != *l).unwrap_or(false) || !path_ok(&m.path) {
                continue;
            }
            let (chunk_pk, pinned) = (c.id, pins.contains(&(m.path.clone(), String::new())) || (!m.symbol.is_empty() && pins.contains(&(m.path.clone(), m.symbol.clone()))));
            if !seen_chunks.insert((m.kind.clone(), m.path.clone(), m.start, chunk_pk)) {
                continue;
            }
            let norm = if max > 0.0 { (-c.raw / max).clamp(0.0, 1.0) } else { 1.0 };
            let age_days = ((now_ms - m.mtime).max(0) as f64) / 86_400_000.0;
            let overlap = entity_overlap(&q.words, &m.symbol, &m.path);
            let weight = if m.kind == "doc" { DOC_WEIGHT } else { 1.0 };
            let score = weight * final_score(&ScoreInput { bm25_norm: norm, age_days, entity_overlap: overlap, pinned });
            scored.push((Hit { chunk_id: c.id, path: m.path, start_line: m.start, end_line: m.end, symbol: m.symbol, language: m.language, kind: m.kind, score, bm25: -c.raw, pinned, snippet: vec![] }, c.content));
        }
    }
    scored.sort_by(|(a, _), (b, _)| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.path.cmp(&b.path)).then(a.start_line.cmp(&b.start_line)));
    let mut per_file: HashMap<String, usize> = HashMap::new();
    for (mut h, content) in scored {
        let n = per_file.entry(h.path.clone()).or_default();
        if *n >= PER_FILE_CAP { continue; }
        *n += 1;
        // Redaction and snippets only for the hits that are returned.
        if h.kind != "path" {
            h.snippet = build_snippet(&redact(&content), h.start_line, &term_list, 1);
        }
        res.hits.push(h);
        if res.hits.len() >= limit { break; }
    }
    res.took_ms = started.elapsed().as_millis() as u64;
    Ok(res)
}
