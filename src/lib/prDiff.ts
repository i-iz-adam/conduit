import type { InlineDraft, PatchHunk, PatchLine } from "./ipc";

/** Only lines that exist on the new side (added or unchanged) can take an inline review comment. */
export const commentable = (l: PatchLine): boolean => l.newNo !== null;

export const lineKey = (path: string, line: number) => `${path}:${line}`;

/** Drafts grouped by `path:line`, for rendering under the right diff row. */
export function groupDrafts(drafts: InlineDraft[]): Map<string, InlineDraft[]> {
  const m = new Map<string, InlineDraft[]>();
  for (const d of drafts) m.set(lineKey(d.path, d.line), [...(m.get(lineKey(d.path, d.line)) ?? []), d]);
  return m;
}

export function hunkStats(hunks: PatchHunk[]): { add: number; del: number } {
  let add = 0;
  let del = 0;
  for (const h of hunks) for (const l of h.lines) l.kind === "add" ? add++ : l.kind === "del" ? del++ : 0;
  return { add, del };
}

/** What the merge button may do, from the facts on the card. Pure so the rules are tested. */
export function mergeGate(p: { state: string; merged: boolean; draft: boolean; mergeable: boolean | null; checks: { state: string } }): { ok: boolean; why: string } {
  if (p.merged) return { ok: false, why: "Already merged" };
  if (p.state !== "open") return { ok: false, why: "The pull request is closed" };
  if (p.draft) return { ok: false, why: "Still a draft: mark it ready for review first" };
  if (p.mergeable === false) return { ok: false, why: "Has conflicts with the base branch" };
  if (p.checks.state === "failure") return { ok: false, why: "CI is failing" };
  if (p.checks.state === "pending") return { ok: false, why: "CI is still running" };
  return { ok: true, why: p.checks.state === "none" ? "No CI checks reported" : "" };
}

export function ciSummary(c: { state: string; runs: { name: string; status: string; conclusion: string | null }[] }): string {
  if (c.runs.length === 0) return c.state;
  const done = c.runs.filter((r) => r.status === "completed").length;
  return `${c.state} (${done}/${c.runs.length} checks done)`;
}
