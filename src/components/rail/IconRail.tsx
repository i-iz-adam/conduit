import { VIEWS, type ViewDef } from "../../views/registry";
import { useActiveWorkspace, useApp } from "../../stores/app";
import { initials } from "../../lib/format";

function RailButton({ view }: { view: ViewDef }) {
  const active = useApp((s) => s.activeView === view.id);
  const setView = useApp((s) => s.setView);
  const Icon = view.icon;
  return (
    <button
      onClick={() => setView(view.id)}
      title={view.tooltip}
      aria-label={view.tooltip}
      aria-current={active ? "page" : undefined}
      className={`relative flex h-10 w-10 items-center justify-center rounded-xl border transition-all ${
        active
          ? "border-indigo-500/30 bg-indigo-500/15 text-indigo-400"
          : "border-transparent text-slate-400 hover:bg-slatecard hover:text-slate-200"
      }`}
    >
      <Icon className="h-4 w-4" strokeWidth={2} />
      {active && <span className="absolute -left-[9px] h-5 w-1 rounded-r-full bg-accent" />}
    </button>
  );
}

export function IconRail() {
  const ws = useActiveWorkspace();
  return (
    <aside className="z-30 flex w-14 shrink-0 flex-col items-center justify-between border-r bg-rail py-3">
      <div className="flex flex-col items-center gap-2">
        <div
          title={ws ? ws.name : "No workspace"}
          className="h-9 w-9 rounded-xl bg-gradient-to-br from-accent to-cyan-500 p-px shadow-md shadow-indigo-500/25"
        >
          <div className="flex h-full w-full items-center justify-center rounded-[11px] bg-obsidian font-mono text-xs font-bold text-cyan-300">
            {ws ? initials(ws.name) : "··"}
          </div>
        </div>
        <div className="my-1 h-px w-6 bg-borderline" />
        {VIEWS.filter((v) => v.group === "top").map((v) => <RailButton key={v.id} view={v} />)}
      </div>
      <div className="flex flex-col items-center gap-2">
        <div className="mb-1 h-px w-6 bg-borderline" />
        {VIEWS.filter((v) => v.group === "bottom").map((v) => <RailButton key={v.id} view={v} />)}
      </div>
    </aside>
  );
}
