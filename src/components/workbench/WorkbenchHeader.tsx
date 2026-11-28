import { useApp, type WorkbenchMode } from "../../stores/app";
import { useCards } from "../../stores/cards";

const TABS: { id: WorkbenchMode; label: string; hint: string }[] = [
  { id: "ops", label: "Connected Ops", hint: "Edit a field on a card: everything that depends on it updates, or is flagged as changed upstream." },
  { id: "github", label: "GitHub Self-Dev", hint: "Self-dev lens: diffs from worktree edits now; issues and PR cards arrive with Slices 5-6." },
];

/** The `Connected Ops | GitHub Self-Dev` toggle from the prototype, plus the contextual hint. */
export function WorkbenchHeader() {
  const mode = useApp((s) => s.workbenchMode);
  const setMode = useApp((s) => s.setWorkbenchMode);
  const count = useCards((s) => s.order.length);
  const clearAll = useCards((s) => s.clearAll);
  return (
    <div className="flex shrink-0 items-center justify-between gap-3 border-b bg-[#0F1217] px-4 py-2">
      <div className="inline-flex rounded-xl border bg-slatecard p-1">
        {TABS.map((t) => (
          <button key={t.id} onClick={() => setMode(t.id)} aria-pressed={mode === t.id} className={`rounded-lg px-3 py-1 text-xs font-semibold transition-all ${mode === t.id ? "border border-indigo-500/30 bg-indigo-500/20 text-indigo-300" : "text-slate-400 hover:text-slate-200"}`}>
            {t.label}
          </button>
        ))}
      </div>
      <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-slate-400">{TABS.find((t) => t.id === mode)?.hint}</span>
      {count > 0 && <button onClick={() => void clearAll()} className="shrink-0 text-[10px] text-slate-500 hover:text-slate-200" title="Remove every card from the Workbench">Clear canvas</button>}
    </div>
  );
}
