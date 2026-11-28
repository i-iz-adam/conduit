import { describe, expect, it } from "vitest";
import { componentLens, connectorPath, downstreamOf, layerColumns } from "./cardGraph";
import { getAt, setAt } from "./cardData";

describe("layerColumns", () => {
  it("puts a chain in successive columns and independent cards in column 0", () => {
    expect(layerColumns(["a", "b", "c", "z"], [{ from: "a", to: "b" }, { from: "b", to: "c" }])).toEqual([["a", "z"], ["b"], ["c"]]);
  });
  it("uses the longest path for diamonds and keeps creation order inside a column", () => {
    const e = [{ from: "a", to: "b" }, { from: "a", to: "c" }, { from: "b", to: "d" }, { from: "c", to: "d" }, { from: "a", to: "d" }];
    expect(layerColumns(["a", "b", "c", "d"], e)).toEqual([["a"], ["b", "c"], ["d"]]);
  });
  it("ignores unknown ids and survives a corrupt cycle", () => {
    expect(layerColumns(["a", "b"], [{ from: "ghost", to: "a" }])).toEqual([["a", "b"]]);
    const cyc = layerColumns(["a", "b", "c"], [{ from: "b", to: "c" }, { from: "c", to: "b" }]);
    expect(cyc.flat().sort()).toEqual(["a", "b", "c"]);
  });
  it("every edge points to a later column", () => {
    const edges = [{ from: "a", to: "c" }, { from: "b", to: "c" }, { from: "c", to: "d" }];
    const cols = layerColumns(["a", "b", "c", "d"], edges);
    const col = (id: string) => cols.findIndex((c) => c.includes(id));
    for (const e of edges) expect(col(e.from)).toBeLessThan(col(e.to));
  });
});

describe("componentLens", () => {
  const lens = (m: Record<string, "ops" | "github">) => (id: string) => m[id];
  it("a chain follows its github member", () => {
    const r = componentLens(["read", "diff", "time", "event"], [{ from: "read", to: "diff" }, { from: "time", to: "event" }], lens({ read: "ops", diff: "github", time: "ops", event: "ops" }));
    expect(r.get("read")).toBe("github");
    expect(r.get("diff")).toBe("github");
    expect(r.get("time")).toBe("ops");
    expect(r.get("event")).toBe("ops");
  });
});

describe("connectorPath", () => {
  const box = (l: number, t: number, w = 100, h = 50) => ({ left: l, top: t, right: l + w, bottom: t + h });
  it("goes right-edge to left-edge", () => {
    const p = connectorPath(box(0, 0), box(200, 100));
    expect(p.startsWith("M 100 25 C")).toBe(true);
    expect(p.endsWith("200 125")).toBe(true);
    expect(p).not.toMatch(/NaN/);
  });
  it("falls back to bottom-to-top inside one column", () => {
    expect(connectorPath(box(0, 0), box(0, 200))).toMatch(/^M 50 50 C/);
  });
});

describe("downstreamOf and pointers", () => {
  it("collects transitive dependants", () => {
    expect([...downstreamOf("a", [{ from: "a", to: "b" }, { from: "b", to: "c" }, { from: "x", to: "y" }])].sort()).toEqual(["b", "c"]);
  });
  it("getAt/setAt round trip and never mutate the input", () => {
    const d = { args: { start: "a" } };
    const n = setAt(d, "/args/start", "b");
    expect(getAt(n, "/args/start")).toBe("b");
    expect(d.args.start).toBe("a");
    expect(getAt(setAt({}, "/x~1y/z", 1), "/x~1y/z")).toBe(1);
    expect(setAt(d, "nope", 1)).toBe(d);
  });
});
