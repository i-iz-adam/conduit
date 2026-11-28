import { ChevronsLeft, ChevronsRight } from "lucide-react";
import { useMemo } from "react";
import { useCards } from "../../stores/cards";
import { useApp } from "../../stores/app";
import { componentLens } from "../../lib/cardGraph";
import { getCardDef, lensOfKind } from "../cards/registry";

/** Right rail: every card in the current mode as a node, with its links. Click a node to flash and scroll to it. */
export function ContextGraph() {
  const open = useApp((s) => s.contextGraphOpen);
  const toggle = useApp((s) => s.toggleContextGraph);
  const mode = useApp((s) => s.workbenchMode);
  const { cards, order, edges, highlight } = useCards();

  const view = useMemo(() => {
    const ids = order.filter((id) => cards[id]);
    const all = Object.values(edges);
    const lens = componentLens(ids, all, (id) => lensOfKind(cards[id].kind));
    const shown = new Set(ids.filter((id) => lens.get(id) === mode));
    return { ids: ids.filter((id) => shown.has(id)), edges: all.filter((e) => shown.has(e.from) && shown.has(e.to)) };
  }, [cards, order, edges, mode]);

  const jump = (id: string) => {
    highlight(id);
    document.querySelector(`[data-card-id="${CSS.escape(id)}"]`)?.scrollIntoView({ behavior: "smooth", block: "center", inline: "center" });
  };

  if (!open) {
    return (
      <aside className="flex w-9 shrink-0 flex-col items-center border-l bg-[#0F1217] py-2.5">
        <button onClick={toggle} title="Show Context Graph" aria-label="Show Context Graph" className="rounded p-1 text-slate-400 hover:bg-slatecard hover:text-white"><ChevronsLeft className="h-4 w-4" /></button>
        <span className="mt-3 font-mono text-[10px] text-cyan-400 [writing-mode:vertical-rl]">Context Graph · {view.ids.length}</span>
      </aside>
    );
  }

  return (
    <aside className="flex w-[21%] min-w-[220px] max-w-[260px] shrink-0 flex-col border-l bg-[#0F1217]">
      <div className="flex shrink-0 items-center justify-between border-b px-4 py-2.5">
        <span className="text-xs font-semibold uppercase tracking-wider text-slate-300">Context Graph</span>
        <div className="flex items-center gap-2">
          <span className="font-mono text-[10px] text-cyan-400">{view.ids.length} Node{view.ids.length === 1 ? "" : "s"}</span>
          <button onClick={toggle} title="Collapse" aria-label="Collapse Context Graph" className="rounded p-0.5 text-slate-500 hover:text-white"><ChevronsRight className="h-4 w-4" /></button>
        </div>
      </div>
      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-3.5 text-xs">
        {view.ids.length === 0 && <div className="rounded-xl border border-dashed p-3 text-[11px] text-slate-500">No nodes yet. Cards and the links between them show up here.</div>}
        {view.ids.map((id) => {
          const c = cards[id];
          const up = view.edges.filter((e) => e.to === id).length;
          const down = view.edges.filter((e) => e.from === id).length;
          return (
            <button key={id} onClick={() => jump(id)} className="w-full rounded-xl border bg-slatecard p-2.5 text-left transition-colors hover:bg-surface">
              <div className="truncate font-semibold text-white">{c.title}</div>
              <div className="mt-0.5 flex items-center gap-1.5 font-mono text-[10px] text-slate-400">
                <span className="text-cyan-300">{getCardDef(c.kind).label}</span>
                <span>{up} in · {down} out</span>
                {c.stale && <span className="text-amber-300">stale</span>}
              </div>
            </button>
          );
        })}
        {view.edges.length > 0 && (
          <div className="pt-2">
            <div className="mb-1.5 font-mono text-[10px] uppercase tracking-wider text-slate-500">Links</div>
            {view.edges.map((e) => (
              <div key={e.id} className="flex items-center gap-1.5 py-0.5 font-mono text-[10px] text-slate-400">
                <span className="truncate">{cards[e.from]?.title}</span>
                <span className="shrink-0 text-cyan-400">→</span>
                <span className="truncate">{cards[e.to]?.title}</span>
                <span className={`ml-auto shrink-0 ${e.bindings.length ? "text-emerald-300" : "text-slate-500"}`}>{e.bindings.length ? "live" : "flag"}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </aside>
  );
}
