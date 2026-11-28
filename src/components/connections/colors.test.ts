import { describe, expect, it } from "vitest";
import { nextColor, parseRepoInput, resetIn } from "./colors";

describe("parseRepoInput", () => {
  it("accepts owner/name and GitHub URLs", () => {
    expect(parseRepoInput("acme/conduit")).toBe("acme/conduit");
    expect(parseRepoInput(" https://github.com/acme/conduit.git ")).toBe("acme/conduit");
    expect(parseRepoInput("git@github.com:acme/conduit.git")).toBe("acme/conduit");
    expect(parseRepoInput("https://ghe.corp.example/acme/my.repo_2/")).toBe("acme/my.repo_2");
  });
  it("rejects anything else", () => {
    for (const bad of ["", "acme", "a/b/c", "acme/..", "-x/y", "acme/con duit", "https://github.com/acme"]) expect(parseRepoInput(bad)).toBeNull();
  });
});

describe("nextColor", () => {
  it("picks the first colour not yet used, then cycles", () => {
    expect(nextColor([])).toBe("indigo");
    expect(nextColor(["indigo", "emerald"])).toBe("amber");
    expect(nextColor(["indigo", "emerald", "amber", "rose", "cyan", "violet"])).toBe("indigo");
  });
});

describe("resetIn", () => {
  it("formats seconds, minutes and hours", () => {
    expect(resetIn(1000 + 30, 1000 * 1000)).toBe("30s");
    expect(resetIn(1000 + 600, 1000 * 1000)).toBe("10m");
    expect(resetIn(1000 + 7200, 1000 * 1000)).toBe("2h");
    expect(resetIn(10, 1000 * 1000)).toBe("0s");
  });
});
