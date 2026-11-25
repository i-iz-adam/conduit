/** "conduit-app" -> "CA", "web-portal" -> "WP", "conduit" -> "CO" */
export function initials(name: string): string {
  const parts = name.split(/[-_\s.]+/).filter(Boolean);
  const raw = parts.length > 1 ? parts[0][0] + parts[1][0] : name.slice(0, 2);
  return raw.toUpperCase();
}

const STACK_LABELS: Record<string, string> = { rust: "Rust", ts: "TypeScript", java: "Java", python: "Python" };
export const stackLabel = (s: string) => STACK_LABELS[s] ?? s;
