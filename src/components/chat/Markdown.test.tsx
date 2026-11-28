import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { Markdown } from "./Markdown";

const html = (t: string) => renderToStaticMarkup(<Markdown text={t} />);

describe("Markdown", () => {
  it("renders bold instead of showing asterisks", () => {
    const out = html("The current time is **08:33:29 UTC** on **November 28, 2026**.");
    expect(out).toContain("<strong");
    expect(out).not.toContain("**");
  });
  it("renders lists, inline code and fenced code", () => {
    const out = html("- one\n- two\n\nuse `cargo test`\n\n```rust\nfn main() {}\n```");
    expect(out).toContain("<ul");
    expect(out).toContain("<pre");
    expect(out).toContain("cargo test");
  });
  it("never renders raw HTML from the model", () => {
    const out = html('<img src=x onerror="alert(1)"><script>alert(1)</script>hi');
    expect(out).not.toContain("<img");
    expect(out).not.toContain("<script");
  });
  it("shows links but they cannot navigate the app", () => {
    expect(html("[docs](https://example.com)")).toContain('title="https://example.com"');
  });
  it("renders GFM tables", () => {
    expect(html("| a | b |\n|---|---|\n| 1 | 2 |")).toContain("<table");
  });
  it("tolerates half-finished markdown while streaming", () => {
    expect(() => html("**bold not closed and `code")).not.toThrow();
  });
});
