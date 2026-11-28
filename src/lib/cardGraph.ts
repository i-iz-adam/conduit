/** Pure layout and lens logic for the Workbench card DAG. No React, no Tauri: unit-tested in cardGraph.test.ts. */

export interface EdgeRef { from: string; to: string }
export type Lens = "ops" | "github";

/**
 * Longest-path layering: a card always sits in a column to the right of every card that feeds it, so connector
 * lines always run left to right. Order inside a column follows `ids` (creation order). Edges to unknown ids are
 * ignored and a corrupt cycle cannot hang the UI (cycle members fall back to column 0).
 */
export function layerColumns(ids: string[], edges: EdgeRef[]): string[][] {
  const known = new Set(ids);
  const valid = edges.filter((e) => known.has(e.from) && known.has(e.to) && e.from !== e.to);
  const indeg = new Map<string, number>(ids.map((id) => [id, 0]));
  const out = new Map<string, string[]>();
  for (const e of valid) {
    indeg.set(e.to, (indeg.get(e.to) ?? 0) + 1);
    out.set(e.from, [...(out.get(e.from) ?? []), e.to]);
  }
  const depth = new Map<string, number>(ids.map((id) => [id, 0]));
  const queue = ids.filter((id) => indeg.get(id) === 0);
  const seen = new Set<string>();
  while (queue.length) {
    const n = queue.shift() as string;
    seen.add(n);
    for (const m of out.get(n) ?? []) {
      depth.set(m, Math.max(depth.get(m) ?? 0, (depth.get(n) ?? 0) + 1));
      indeg.set(m, (indeg.get(m) ?? 1) - 1);
      if (indeg.get(m) === 0) queue.push(m);
    }
  }
  for (const id of ids) if (!seen.has(id)) depth.set(id, 0);
  const cols: string[][] = [];
  for (const id of ids) {
    const d = depth.get(id) ?? 0;
    (cols[d] ??= []).push(id);
  }
  return cols.filter((c) => c && c.length);
}

/**
 * Which workbench mode (lens) shows each card. A card belongs to the lens its kind declares, except that a whole
 * connected chain follows its most specific member: if any card in the chain is `github`, the chain is `github`.
 * That keeps `read_file -> code.diff` together instead of cutting the line between two modes.
 */
export function componentLens(ids: string[], edges: EdgeRef[], lensOf: (id: string) => Lens): Map<string, Lens> {
  const parent = new Map<string, string>(ids.map((id) => [id, id]));
  const find = (x: string): string => {
    let r = x;
    while (parent.get(r) !== r) r = parent.get(r) as string;
    parent.set(x, r);
    return r;
  };
  for (const e of edges) if (parent.has(e.from) && parent.has(e.to)) parent.set(find(e.from), find(e.to));
  const github = new Set<string>();
  for (const id of ids) if (lensOf(id) === "github") github.add(find(id));
  return new Map(ids.map((id) => [id, github.has(find(id)) ? "github" : "ops"] as const));
}

export interface Box { left: number; top: number; right: number; bottom: number }

/** Cubic bezier from the right edge of `a` to the left edge of `b` (the prototype's connector shape). */
export function connectorPath(a: Box, b: Box): string {
  const [x1, y1] = [a.right, (a.top + a.bottom) / 2];
  const [x2, y2] = [b.left, (b.top + b.bottom) / 2];
  if (x2 - x1 < 12) {
    // Same column (a hand-drawn link): leave from the bottom, enter at the top.
    const [sx, sy, ex, ey] = [(a.left + a.right) / 2, a.bottom, (b.left + b.right) / 2, b.top];
    const dy = Math.max(24, Math.abs(ey - sy) / 2);
    return `M ${sx} ${sy} C ${sx} ${sy + dy}, ${ex} ${ey - dy}, ${ex} ${ey}`;
  }
  const dx = Math.max(32, (x2 - x1) / 2);
  return `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
}

/** Everything reachable downstream of `id` (not including `id`). */
export function downstreamOf(id: string, edges: EdgeRef[]): Set<string> {
  const out = new Set<string>();
  const q = [id];
  while (q.length) {
    const n = q.shift() as string;
    for (const e of edges) if (e.from === n && !out.has(e.to)) { out.add(e.to); q.push(e.to); }
  }
  return out;
}
