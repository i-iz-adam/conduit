import type { ModelView } from "../../lib/ipc";
import { fmtDuration } from "../../lib/format";

const BADGE: Record<string, string> = {
  active: "bg-cyan-500/20 text-cyan-300",
  ready: "bg-white/5 text-slate-400",
  cooldown: "bg-rose-500/20 text-rose-300",
  capped: "bg-amber-500/20 text-amber-300",
  nokey: "bg-white/5 text-slate-500",
  disabled: "bg-white/5 text-slate-500",
  unavailable: "bg-white/5 text-slate-500",
};

export function ModelCard({ m, priority, elapsed, onEdit, onToggle }: {
  m: ModelView;
  priority: number;
  /** Seconds since the data was fetched, so countdowns tick locally. */
  elapsed: number;
  onEdit: () => void;
  onToggle: () => void;
}) {
  const cooldown = m.cooldownIn !== null ? Math.max(0, m.cooldownIn - elapsed) : null;
  const reset = m.resetIn !== null ? Math.max(0, m.resetIn - elapsed) : null;
  const unlimited = m.windowType === "unlimited";
  const pct = unlimited ? 8 : m.usedPct;
  const status = cooldown !== null && cooldown <= 0 && m.status === "cooldown" ? "ready" : m.status;
  const bar = status === "cooldown" ? "bg-rose-500" : pct > 80 ? "bg-amber-400" : "bg-emerald-400";
  const label =
    status === "cooldown" ? `429 COOLDOWN${cooldown ? ` · ${fmtDuration(cooldown)}` : ""}`
    : status === "capped" ? "AT 90% CAP"
    : status === "nokey" ? "NO KEY"
    : status === "unavailable" ? "NOT LISTED"
    : status.toUpperCase();
  const dim = status === "disabled" || status === "nokey" || status === "unavailable";

  return (
    <div className={`space-y-2.5 rounded-2xl border bg-slatecard p-4 ${status === "active" ? "border-cyan-400/60 shadow-lg shadow-cyan-500/10" : ""} ${dim ? "opacity-60" : ""}`}>
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="truncate text-xs font-semibold text-white">#{priority} {m.displayName}</div>
          <div className="truncate font-mono text-[11px] text-cyan-300" title={m.modelId}>{m.modelId}</div>
        </div>
        <span className={`shrink-0 rounded-full px-1.5 py-0.5 font-mono text-[9px] ${BADGE[status]}`}>{label}</span>
      </div>

      <div className="h-1.5 w-full overflow-hidden rounded-full bg-obsidian">
        <div className={`h-full ${bar} transition-all duration-500`} style={{ width: `${pct}%` }} />
      </div>

      <div className="flex justify-between font-mono text-[10px] text-slate-400">
        <span>
          {unlimited ? "unlimited" : m.limit > 0 ? `${m.used}/${m.limit} ${m.windowType === "5h_window" ? "5H" : m.windowType.toUpperCase()}` : `${m.used} ${m.windowType.toUpperCase()} (no limit set)`}
          {m.rpmLimit > 0 && ` • ${m.minuteRequests}/${m.rpmLimit} RPM`}
        </span>
        <span>{reset !== null && !unlimited ? `Resets: ${fmtDuration(reset)}` : ""}</span>
      </div>

      <div className="flex items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1">
          {m.roles.map((r) => (
            <span key={r} className="rounded border px-1 font-mono text-[9px] text-slate-400">{r}</span>
          ))}
          {!m.verified && (
            <span className="rounded border border-amber-500/40 bg-amber-500/10 px-1 font-mono text-[9px] text-amber-300" title={m.sourceNote}>
              unverified limits
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-2 text-[10px]">
          <button onClick={onEdit} className="text-slate-400 hover:text-white">Edit</button>
          <button onClick={onToggle} className="text-slate-400 hover:text-white">{m.enabled ? "Disable" : "Enable"}</button>
        </div>
      </div>
    </div>
  );
}
