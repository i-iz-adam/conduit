import { useIndexer } from "../../stores/indexer";
import { Play } from "lucide-react";
import { useApp } from "../../stores/app";
import { VIEW_BY_ID } from "../../views/registry";
import { useRouter } from "../../stores/router";
import { useWorktrees } from "../../stores/worktrees";
import { WorkspaceSwitcher } from "./WorkspaceSwitcher";
import { WindowControls } from "./WindowControls";

export function TopBar() {
  const view = useApp((s) => VIEW_BY_ID[s.activeView]);
  const mode = useApp((s) => s.workbenchMode);
  const title = view.id === "workbench" && mode === "github" ? "Workbench — GitHub Self-Dev" : view.title;
  const pill = useApp((s) => s.info?.routerPill ?? null);
  const profile = useApp((s) => s.info?.profile ?? "default");
  const setView = useApp((s) => s.setView);
  const simulate429 = useRouter((s) => s.simulate429);
  // Live actions: Settings (simulate 429) and Director (run verification). Others arrive with their slices.
  const runVerify = useWorktrees((s) => s.runVerify);
  const canVerify = useWorktrees((s) => !!s.selectedId && !s.verifying);
  const rebuildIndex = useIndexer((s) => s.rebuild);
  const onAction = view.id === "memory" ? () => void rebuildIndex() : view.id === "settings" ? () => void simulate429() : view.id === "director" && canVerify ? () => void runVerify(false) : undefined;

  const pillText = pill
    ? `Auto: ${pill.label} (${pill.tier === "free" ? "Free" : pill.tier === "local" ? "Local" : pill.tier})` +
      (pill.windowType === "unlimited" || pill.limit <= 0 ? "" : ` • ${pill.used}/${pill.limit} ${pill.windowType.toUpperCase()}`)
    : "No provider configured";

  return (
    <header data-tauri-drag-region className="z-40 flex h-12 shrink-0 items-center justify-between gap-3 border-b bg-obsidian px-3.5">
      <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-3">
        <WindowControls />
        <div className="h-4 w-px shrink-0 bg-borderline" />
        <WorkspaceSwitcher />
        <span data-tauri-drag-region className="hidden text-xs text-slate-600 lg:inline">/</span>
        <span data-tauri-drag-region className="hidden truncate text-xs font-medium text-slate-300 lg:inline">{title}</span>
        {/* Empty space is the main drag handle; drag only fires on the element carrying the attribute. */}
        <div data-tauri-drag-region className="h-full min-w-6 flex-1" />
      </div>

      <div className="flex shrink-0 items-center gap-2.5">
        {profile !== "default" && (
          <span className="rounded border border-amber-500/30 bg-amber-500/15 px-1.5 py-0.5 font-mono text-[10px] uppercase text-amber-300">
            profile: {profile}
          </span>
        )}
        <button
          onClick={() => setView("settings")}
          title="Manage providers & Auto-Router"
          className="flex items-center gap-2 rounded-lg border bg-slatecard px-3 py-1.5 text-xs transition-all hover:bg-surface"
        >
          <span className={`h-2 w-2 shrink-0 animate-pulse rounded-full ${!pill ? "bg-slate-500" : pill.cooling ? "bg-amber-400" : "bg-emerald-400"}`} />
          <span className="max-w-[300px] truncate font-mono text-[11px] text-slate-100">{pillText}</span>
        </button>
        <button
          disabled={!onAction}
          onClick={onAction}
          title={view.id === "director" ? (onAction ? "Run the verification gate in the selected worktree" : "Select a worktree first") : onAction ? "Cool the active model down like a real 429 and watch failover" : "Wired up in a later slice"}
          className={`flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-semibold text-white shadow-lg shadow-indigo-500/20 ${onAction ? "hover:bg-indigo-400" : "opacity-60"}`}
        >
          <Play className="h-3.5 w-3.5 fill-current" />
          <span className="hidden sm:inline">{view.action}</span>
        </button>
      </div>
    </header>
  );
}
