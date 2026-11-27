//! Tiny line diff (LCS) used to preview edits on approval cards. Not a general diff engine: inputs over
//! `MAX_LINES` lines fall back to "everything replaced" rather than burning memory.

use serde::Serialize;

pub const MAX_LINES: usize = 2500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Add,
    Del,
    Ctx,
    Gap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffRow {
    pub k: Op,
    pub t: String,
}

fn rows(old: &str, new: &str) -> Vec<DiffRow> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let r = |k, t: &str| DiffRow { k, t: t.to_string() };
    if a.len() > MAX_LINES || b.len() > MAX_LINES {
        return a.iter().map(|l| r(Op::Del, l)).chain(b.iter().map(|l| r(Op::Add, l))).collect();
    }
    // Trim the common prefix/suffix so the DP only covers the changed middle.
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let (n, m) = (am.len(), bm.len());
    let mut t = vec![0u16; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i * (m + 1) + j] = if am[i] == bm[j] { t[(i + 1) * (m + 1) + j + 1] + 1 } else { t[(i + 1) * (m + 1) + j].max(t[i * (m + 1) + j + 1]) };
        }
    }
    let mut out: Vec<DiffRow> = a[..pre].iter().map(|l| r(Op::Ctx, l)).collect();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && am[i] == bm[j] {
            out.push(r(Op::Ctx, am[i]));
            i += 1;
            j += 1;
        } else if j < m && (i == n || t[i * (m + 1) + j + 1] >= t[(i + 1) * (m + 1) + j]) {
            out.push(r(Op::Add, bm[j]));
            j += 1;
        } else {
            out.push(r(Op::Del, am[i]));
            i += 1;
        }
    }
    out.extend(a[a.len() - suf..].iter().map(|l| r(Op::Ctx, l)));
    out
}

/// Diff rows with `ctx` lines of context around changes, gaps collapsed, capped at `max_rows`.
/// Returns (rows, additions, deletions, truncated).
pub fn preview(old: &str, new: &str, ctx: usize, max_rows: usize) -> (Vec<DiffRow>, usize, usize, bool) {
    let all = rows(old, new);
    let adds = all.iter().filter(|x| x.k == Op::Add).count();
    let dels = all.iter().filter(|x| x.k == Op::Del).count();
    let changed: Vec<usize> = all.iter().enumerate().filter(|(_, x)| x.k != Op::Ctx).map(|(i, _)| i).collect();
    let mut keep = vec![false; all.len()];
    for &c in &changed {
        for k in c.saturating_sub(ctx)..=(c + ctx).min(all.len().saturating_sub(1)) {
            keep[k] = true;
        }
    }
    let mut out = vec![];
    let mut gap = false;
    let mut truncated = false;
    for (i, row) in all.into_iter().enumerate() {
        if !keep[i] {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push(DiffRow { k: Op::Gap, t: "…".into() });
        }
        gap = false;
        if out.len() >= max_rows {
            truncated = true;
            break;
        }
        out.push(row);
    }
    (out, adds, dels, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_adds_deletes_and_collapses_unchanged_regions() {
        let old = (1..=20).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let new = old.replace("line 3\n", "line three\n").replace("line 18\n", "line 18\nextra\n");
        let (rows, a, d, trunc) = preview(&old, &new, 1, 100);
        assert_eq!((a, d, trunc), (2, 1, false));
        assert!(rows.iter().any(|r| r.k == Op::Del && r.t == "line 3"));
        assert!(rows.iter().any(|r| r.k == Op::Add && r.t == "line three"));
        assert!(rows.iter().any(|r| r.k == Op::Add && r.t == "extra"));
        assert!(rows.iter().any(|r| r.k == Op::Gap), "far-apart hunks are separated");
        assert!(rows.len() < 14);
    }

    #[test]
    fn identical_new_file_and_huge_inputs() {
        assert_eq!(preview("a\nb", "a\nb", 2, 10).0.len(), 0);
        let (rows, a, d, _) = preview("", "x\ny\n", 2, 10);
        assert_eq!((rows.len(), a, d), (2, 2, 0));
        let big = "x\n".repeat(MAX_LINES + 5);
        let (_, a, d, trunc) = preview(&big, "y\n", 1, 50);
        assert_eq!((a, d, trunc), (1, MAX_LINES + 5, true));
    }
}
