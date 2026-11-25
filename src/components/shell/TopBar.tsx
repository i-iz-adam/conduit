import { Play } from "lucide-react";
import { useApp } from "../../stores/app";
import { VIEW_BY_ID } from "../../views/registry";
import { WorkspaceSwitcher } from "./WorkspaceSwitcher";

export function TopBar() {
  const view = useApp((s) => VIEW_BY_ID[s.activeView]);
  const pill = useApp((s) => s.info?.routerPill ?? null);
  const profile = useApp((s) => s.info?.profile ?? "default");
  const setView = useApp((s) => s.setView);

  const pillText = pill
    ? `Auto: ${pill.label} (${pill.tier === "free" ? "Free" : pill.tier === "local" ? "Local" : pill.tier})` +
      (pill.windowType === "unlimited" ? "" : ` • ${pill.used}/${pill.limit} ${pill.windowType.toUpperCase()}`)
    : "No provider configured";

  return (
    <header className="z-40 flex h-12 shrink-0 items-center justify-between gap-3 border-b bg-obsidian px-3.5">
      <div className="flex min-w-0 items-center gap-3">
        <WorkspaceSwitcher />
        <span className="hidden text-xs text-slate-600 lg:inline">/</span>
        <span className="hidden truncate text-xs font-medium text-slate-300 lg:inline">{view.title}</span>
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
          <span className={`h-2 w-2 shrink-0 animate-pulse rounded-full ${pill ? "bg-emerald-400" : "bg-slate-500"}`} />
          <span className="max-w-[300px] truncate font-mono text-[11px] text-slate-100">{pillText}</span>
        </button>
        <button
          disabled
          title="Wired up in a later slice"
          className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-semibold text-white opacity-60 shadow-lg shadow-indigo-500/20"
        >
          <Play className="h-3.5 w-3.5 fill-current" />
          <span className="hidden sm:inline">{view.action}</span>
        </button>
      </div>
    </header>
  );
}
