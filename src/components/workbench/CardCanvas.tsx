import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useCards } from "../../stores/cards";
import { useApp } from "../../stores/app";
import { componentLens, connectorPath, layerColumns } from "../../lib/cardGraph";
import { lensOfKind } from "../cards/registry";
import { CardShell } from "../cards/CardShell";

interface Line { id: string; d: string; x1: number; x2: number; stale: boolean; live: boolean }

/**
 * The Workbench canvas. Cards are laid out in dependency columns (a card is always to the right of the cards that
 * feed it) and every CardEdge is drawn as a live SVG bezier between the two card elements, as in the prototype.
 * Lines are measured from the DOM, so they follow any card height change (editing, expanding, resizing).
 */
export function CardCanvas({ empty }: { empty: ReactNode }) {
  const mode = useApp((s) => s.workbenchMode);
  const cards = useCards((s) => s.cards);
  const order = useCards((s) => s.order);
  const edges = useCards((s) => s.edges);
  const pulses = useCards((s) => s.pulses);
  const box = useRef<HTMLDivElement>(null);
  const [lines, setLines] = useState<Line[]>([]);

  const { columns, visibleEdges, hidden } = useMemo(() => {
    const ids = order.filter((id) => cards[id]);
    const all = Object.values(edges);
    const lens = componentLens(ids, all, (id) => lensOfKind(cards[id].kind));
    const shown = ids.filter((id) => lens.get(id) === mode);
    const set = new Set(shown);
    return { columns: layerColumns(shown, all), visibleEdges: all.filter((e) => set.has(e.from) && set.has(e.to)), hidden: ids.length - shown.length };
  }, [cards, order, edges, mode]);

  const measure = useCallback(() => {
    const root = box.current;
    if (!root) return;
    const r0 = root.getBoundingClientRect();
    const rect = (id: string) => {
      const el = root.querySelector<HTMLElement>(`[data-card-id="${CSS.escape(id)}"]`);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { left: r.left - r0.left, top: r.top - r0.top, right: r.right - r0.left, bottom: r.bottom - r0.top };
    };
    const next: Line[] = [];
    for (const e of visibleEdges) {
      const a = rect(e.from), b = rect(e.to);
      if (!a || !b) continue;
      next.push({ id: e.id, d: connectorPath(a, b), x1: a.right, x2: b.left, stale: !!cards[e.to]?.stale, live: e.bindings.length > 0 });
    }
    setLines((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : next));
  }, [visibleEdges, cards]);

  useLayoutEffect(measure, [measure, columns]);
  useEffect(() => {
    const root = box.current;
    if (!root) return;
    let raf = 0;
    const ro = new ResizeObserver(() => { cancelAnimationFrame(raf); raf = requestAnimationFrame(measure); });
    ro.observe(root);
    root.querySelectorAll("[data-card-id]").forEach((el) => ro.observe(el));
    return () => { cancelAnimationFrame(raf); ro.disconnect(); };
  }, [measure, columns]);

  if (columns.length === 0) {
    return (
      <div className="flex h-full min-h-[300px] flex-col items-center justify-center gap-5 p-8">
        <p className="max-w-sm text-center font-mono text-[11px] leading-relaxed text-slate-500">
          {mode === "ops"
            ? "Tool results appear here as linked cards. Try: \"What time is it? Draft a 30 minute sync with sarah at that time.\""
            : "Self-dev cards appear here: diffs of edits made in a worktree, then issues and PRs (Slices 5-6)."}
          {hidden > 0 && ` ${hidden} card${hidden === 1 ? " is" : "s are"} in the other mode.`}
        </p>
        {mode === "ops" && empty}
      </div>
    );
  }

  return (
    <div ref={box} className="relative flex w-max min-w-full items-start gap-16 p-5">
      <svg className="pointer-events-none absolute inset-0 z-10 h-full w-full overflow-visible" aria-hidden>
        <defs>
          {lines.map((l, i) => (
            // userSpaceOnUse: a bounding-box gradient vanishes on a perfectly horizontal line.
            <linearGradient key={l.id} id={`cg-${i}`} gradientUnits="userSpaceOnUse" x1={l.x1} y1="0" x2={Math.max(l.x2, l.x1 + 1)} y2="0">
              <stop offset="0%" stopColor="#6366F1" />
              <stop offset="100%" stopColor="#06B6D4" />
            </linearGradient>
          ))}
        </defs>
        {lines.map((l, i) => (
          <g key={l.id}>
            <path d={l.d} fill="none" strokeLinecap="round" strokeWidth={2} stroke={l.stale ? "#F59E0B" : `url(#cg-${i})`} strokeDasharray={l.stale ? "5 5" : l.live ? undefined : "2 5"} opacity={0.9} />
            {pulses[l.id] && <path key={pulses[l.id]} d={l.d} pathLength={1} className="connector-pulse" fill="none" stroke="#22D3EE" strokeWidth={3.5} strokeLinecap="round" />}
          </g>
        ))}
      </svg>
      {columns.map((col, i) => (
        <div key={i} className="relative z-20 flex w-[320px] shrink-0 flex-col items-start gap-5">
          {col.map((id) => <CardShell key={id} card={cards[id]} />)}
        </div>
      ))}
    </div>
  );
}
