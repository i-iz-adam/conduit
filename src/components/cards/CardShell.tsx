import { AlertTriangle, Check, X } from "lucide-react";
import type { Card } from "../../lib/ipc";
import { useCards } from "../../stores/cards";
import { useConnectors } from "../../stores/connectors";
import { styleOf } from "../connections/colors";
import { getCardDef, type Accent } from "./registry";

// Literal class names (Tailwind scans source text), one entry per accent.
const ICON: Record<Accent, string> = {
  indigo: "bg-indigo-500/20 text-indigo-400",
  cyan: "bg-cyan-500/15 text-cyan-400",
  emerald: "bg-emerald-500/15 text-emerald-400",
  amber: "bg-amber-500/15 text-amber-400",
  rose: "bg-rose-500/15 text-rose-400",
  violet: "bg-violet-500/15 text-violet-400",
  blue: "bg-blue-500/20 text-blue-400",
};
const PILL: Record<Accent, string> = {
  indigo: "border-indigo-500/30 bg-indigo-500/15 text-indigo-300",
  cyan: "border-cyan-500/30 bg-cyan-500/15 text-cyan-300",
  emerald: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
  amber: "border-amber-500/30 bg-amber-500/15 text-amber-300",
  rose: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  violet: "border-violet-500/30 bg-violet-500/15 text-violet-300",
  blue: "border-blue-500/30 bg-blue-500/15 text-blue-300",
};

/**
 * Frame shared by every card: header (icon, title, kind pill, stale/error state, dismiss) and the registered body.
 * The `data-card-id` attribute is how the canvas finds the element to anchor connector lines to.
 */
export function CardShell({ card }: { card: Card }) {
  const def = getCardDef(card.kind);
  const edit = useCards((s) => s.edit);
  const dismiss = useCards((s) => s.dismiss);
  const clearStale = useCards((s) => s.clearStale);
  const highlighted = useCards((s) => s.highlighted === card.id);
  // Re-keyed on every automatic sync so the flash animation restarts.
  const flash = useCards((s) => s.flashes[card.id]);
  const inst = useConnectors((s) => (card.instanceId ? s.instances.find((i) => i.id === card.instanceId) : undefined));
  const Icon = def.icon;
  const { Body } = def;

  return (
    <div
      data-card-id={card.id}
      className={`group overflow-hidden rounded-2xl border bg-slatecard shadow-xl shadow-black/40 transition-[border-color,box-shadow] duration-300 ${
        highlighted ? "card-highlight" : card.stale ? "border-amber-500/40" : ""
      } ${card.compact ? "w-[260px]" : "w-full"}`}
    >
      <div className="flex items-center justify-between gap-2 border-b bg-[#181C24] px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-lg ${ICON[def.accent]}`}>
            <Icon className="h-3.5 w-3.5" />
          </span>
          <span className="truncate text-xs font-semibold text-white" title={card.title}>{card.title}</span>
          <span className={`hidden shrink-0 rounded-full border px-1.5 py-0.5 font-mono text-[9px] sm:inline ${PILL[def.accent]}`}>{card.compact ? `source · ${def.label}` : def.label}</span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {inst && <span title={`${inst.label} (${inst.identity || inst.status})`} className={`flex items-center gap-1 rounded-full border px-1.5 py-0.5 font-mono text-[9px] ${styleOf(inst.colorTag).pill}`}><span className={`h-1.5 w-1.5 rounded-full ${styleOf(inst.colorTag).dot}`} />{inst.label}</span>}
          {card.status === "error" && <span className="flex items-center gap-1 rounded-full border border-rose-500/30 bg-rose-500/10 px-1.5 py-0.5 font-mono text-[9px] text-rose-300"><AlertTriangle className="h-3 w-3" />failed</span>}
          {card.stale && (
            <button
              onClick={() => void clearStale(card.id)}
              title="An upstream card changed after this one was made. Click to mark it as reviewed."
              className="flex items-center gap-1 rounded-full border border-amber-500/30 bg-amber-500/10 px-1.5 py-0.5 font-mono text-[9px] text-amber-300 hover:bg-amber-500/20"
            >
              upstream changed <Check className="h-3 w-3" />
            </button>
          )}
          <button onClick={() => void dismiss(card.id)} title="Remove from the Workbench" aria-label="Remove card" className="rounded p-0.5 text-slate-500 opacity-0 transition-opacity hover:text-white group-hover:opacity-100 focus:opacity-100">
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
      <div key={flash ?? 0} className={flash ? "field-flash" : undefined}>
        <Body card={card} edit={(pointer, value) => void edit(card.id, pointer, value)} compact={card.compact} />
      </div>
    </div>
  );
}
