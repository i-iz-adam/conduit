import { describe, expect, it } from "vitest";

const sources = import.meta.glob(["../**/*.ts", "../**/*.tsx", "!../**/*.test.*"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;

/**
 * zustand v5: a selector that builds a new array/object on every call (`useStore((s) => s.items.filter(...))`) makes React
 * re-render forever, give up, and unmount the whole app: a blank window. Select the stable value, derive with useMemo.
 */
describe("zustand selectors", () => {
  it("scans the sources", () => {
    expect(Object.keys(sources).length).toBeGreaterThan(20);
  });
  it("never create a new array or object inside the selector", () => {
    const bad = /use[A-Z]\w+\(\s*\(\s*\w+\s*\)\s*=>\s*(\(?\s*\{|\[|[^)]*\.(filter|map|slice|sort|flatMap|concat)\()/;
    expect(Object.entries(sources).filter(([, src]) => bad.test(src)).map(([f]) => f)).toEqual([]);
  });
});
