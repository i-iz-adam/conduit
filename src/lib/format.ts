/** "conduit-app" -> "CA", "web-portal" -> "WP", "conduit" -> "CO" */
export function initials(name: string): string {
  const parts = name.split(/[-_\s.]+/).filter(Boolean);
  const raw = parts.length > 1 ? parts[0][0] + parts[1][0] : name.slice(0, 2);
  return raw.toUpperCase();
}

const STACK_LABELS: Record<string, string> = { rust: "Rust", ts: "TypeScript", java: "Java", python: "Python" };
export const stackLabel = (s: string) => STACK_LABELS[s] ?? s;

/** 3599 -> "59m 59s", 86400 -> "24h 00m", 42 -> "42s" */
export function fmtDuration(secs: number): string {
  const s = Math.max(0, Math.round(secs));
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, "0")}s`;
  return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

export const TIER_LABEL: Record<string, string> = { free: "Free", local: "Local", subscription: "Subscription", paid: "Paid" };
