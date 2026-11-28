/** JSON-pointer helpers for card `data` (RFC 6901). Mirrors `set_pointer` in src-tauri/src/cards/graph.rs. */

const unescape = (t: string) => t.replace(/~1/g, "/").replace(/~0/g, "~");
export const escapePointerToken = (t: string) => t.replace(/~/g, "~0").replace(/\//g, "~1");

export function getAt(data: unknown, pointer: string): unknown {
  if (!pointer.startsWith("/")) return undefined;
  let cur: unknown = data;
  for (const raw of pointer.slice(1).split("/")) {
    if (cur === null || typeof cur !== "object") return undefined;
    cur = (cur as Record<string, unknown>)[unescape(raw)];
  }
  return cur;
}

/** Immutable set; creates missing objects. Returns the input unchanged when the pointer is invalid. */
export function setAt<T>(data: T, pointer: string, value: unknown): T {
  if (!pointer.startsWith("/")) return data;
  const tokens = pointer.slice(1).split("/").map(unescape);
  const go = (node: unknown, i: number): unknown => {
    const key = tokens[i];
    const base: Record<string, unknown> | unknown[] = Array.isArray(node) ? [...node] : node && typeof node === "object" ? { ...(node as object) } : {};
    const child = (base as Record<string, unknown>)[key];
    (base as Record<string, unknown>)[key] = i === tokens.length - 1 ? value : go(child, i + 1);
    return base;
  };
  return go(data, 0) as T;
}

/** The editable inputs of the tool call behind a card (`data.args`). */
export function argsOf(data: Record<string, unknown>): Record<string, unknown> {
  const a = data.args;
  return a && typeof a === "object" && !Array.isArray(a) ? (a as Record<string, unknown>) : {};
}

export const asText = (v: unknown): string => (typeof v === "string" ? v : v === undefined || v === null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
