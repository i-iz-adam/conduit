import { describe, expect, it } from "vitest";
import { commentable, groupDrafts, hunkStats, mergeGate } from "./prDiff";

describe("prDiff", () => {
  it("only added and unchanged lines take inline comments", () => {
    expect(commentable({ kind: "add", oldNo: null, newNo: 3, text: "x" })).toBe(true);
    expect(commentable({ kind: "ctx", oldNo: 2, newNo: 2, text: "x" })).toBe(true);
    expect(commentable({ kind: "del", oldNo: 2, newNo: null, text: "x" })).toBe(false);
  });
  it("groups drafts per path:line", () => {
    const g = groupDrafts([{ path: "a", line: 1, body: "x" }, { path: "a", line: 1, body: "y" }, { path: "b", line: 1, body: "z" }]);
    expect(g.get("a:1")?.length).toBe(2);
    expect(g.get("b:1")?.length).toBe(1);
  });
  it("counts hunk lines", () => {
    expect(hunkStats([{ header: "@@", lines: [{ kind: "add", oldNo: null, newNo: 1, text: "" }, { kind: "del", oldNo: 1, newNo: null, text: "" }, { kind: "ctx", oldNo: 2, newNo: 2, text: "" }] }])).toEqual({ add: 1, del: 1 });
  });
  it("gates the merge button on draft, conflicts and CI", () => {
    const base = { state: "open", merged: false, draft: false, mergeable: true, checks: { state: "success" } };
    expect(mergeGate(base).ok).toBe(true);
    expect(mergeGate({ ...base, draft: true }).why).toMatch(/draft/);
    expect(mergeGate({ ...base, mergeable: false }).ok).toBe(false);
    expect(mergeGate({ ...base, checks: { state: "failure" } }).why).toMatch(/failing/);
    expect(mergeGate({ ...base, checks: { state: "pending" } }).ok).toBe(false);
    expect(mergeGate({ ...base, mergeable: null }).ok).toBe(true);
    expect(mergeGate({ ...base, merged: true }).ok).toBe(false);
    expect(mergeGate({ ...base, state: "closed" }).ok).toBe(false);
  });
});
