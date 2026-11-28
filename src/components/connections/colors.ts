import type { ColorTag, ConnectorStatus } from "../../lib/ipc";

// Literal class names so Tailwind's scanner sees them.
export const COLOR_STYLES: Record<ColorTag, { bar: string; pill: string; dot: string }> = {
  indigo: { bar: "border-l-indigo-500", pill: "bg-indigo-500/15 text-indigo-300 border-indigo-500/30", dot: "bg-indigo-400" },
  emerald: { bar: "border-l-emerald-500", pill: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30", dot: "bg-emerald-400" },
  amber: { bar: "border-l-amber-500", pill: "bg-amber-500/15 text-amber-300 border-amber-500/30", dot: "bg-amber-400" },
  rose: { bar: "border-l-rose-500", pill: "bg-rose-500/15 text-rose-300 border-rose-500/30", dot: "bg-rose-400" },
  cyan: { bar: "border-l-cyan-500", pill: "bg-cyan-500/15 text-cyan-300 border-cyan-500/30", dot: "bg-cyan-400" },
  violet: { bar: "border-l-violet-500", pill: "bg-violet-500/15 text-violet-300 border-violet-500/30", dot: "bg-violet-400" },
};

export const COLOR_ORDER: ColorTag[] = ["indigo", "emerald", "amber", "rose", "cyan", "violet"];
export const styleOf = (c: string) => COLOR_STYLES[(c as ColorTag)] ?? COLOR_STYLES.indigo;

export const STATUS_STYLE: Record<ConnectorStatus, { label: string; cls: string }> = {
  connected: { label: "connected", cls: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300" },
  error: { label: "needs attention", cls: "border-rose-500/30 bg-rose-500/15 text-rose-300" },
  rate_limited: { label: "rate limited", cls: "border-amber-500/30 bg-amber-500/15 text-amber-300" },
  disconnected: { label: "no token", cls: "border-slate-500/30 bg-slate-500/15 text-slate-300" },
};

/** The next free colour for a new instance of a type, so two accounts never start out identical. */
export function nextColor(used: string[]): ColorTag {
  return COLOR_ORDER.find((c) => !used.includes(c)) ?? COLOR_ORDER[used.length % COLOR_ORDER.length];
}

/** `owner/name` or a GitHub URL -> `owner/name`; null when it is neither. Mirrors RepoRef::parse in Rust (which has the final say). */
export function parseRepoInput(raw: string): string | null {
  let s = raw.trim().replace(/\.git$/, "").replace(/\/+$/, "");
  const m = /^(?:https?:\/\/[^/]+\/|git@[^:]+:)(.+)$/.exec(s);
  if (m) s = m[1];
  const parts = s.split("/");
  if (parts.length !== 2) return null;
  const [o, n] = parts;
  if (!/^[A-Za-z0-9][A-Za-z0-9-]{0,38}$/.test(o) || !/^[A-Za-z0-9._-]{1,100}$/.test(n) || n === "." || n === "..") return null;
  return `${o}/${n}`;
}

export function resetIn(resetAt: number, now = Date.now()): string {
  const s = Math.max(0, Math.round(resetAt - now / 1000));
  if (s < 90) return `${s}s`;
  return s < 5400 ? `${Math.round(s / 60)}m` : `${Math.round(s / 3600)}h`;
}
