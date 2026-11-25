import { useEffect, useRef, useState } from "react";
import { ChevronsUpDown, FolderPlus } from "lucide-react";
import { useActiveWorkspace, useApp } from "../../stores/app";
import { initials, stackLabel } from "../../lib/format";

export function WorkspaceSwitcher() {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const ws = useActiveWorkspace();
  const { workspaces, selectWorkspace, openFolderAsWorkspace } = useApp();

  useEffect(() => {
    const close = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, []);

  const meta = ws ? (ws.stack.length ? ws.stack.map(stackLabel).join(" + ") : ws.rootPath) : "Open a folder to begin";

  return (
    <div ref={ref} className="relative">
      <button
        onClick={() => setOpen((o) => !o)}
        className="flex max-w-[420px] items-center gap-2 rounded-lg border bg-slatecard px-2.5 py-1.5 text-xs transition-colors hover:bg-surface"
      >
        <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-md border border-indigo-500/30 bg-indigo-500/20 font-mono text-[10px] font-bold text-indigo-300">
          {ws ? initials(ws.name) : "··"}
        </span>
        <span className="shrink-0 font-semibold text-white">{ws ? ws.name : "No workspace"}</span>
        <span className="hidden truncate font-mono text-[11px] text-slate-400 md:inline">{meta}</span>
        {ws?.isSelfDev && (
          <span className="hidden shrink-0 rounded border border-cyan-500/30 bg-cyan-500/15 px-1.5 py-0.5 font-mono text-[10px] text-cyan-300 sm:inline-flex">
            Self-Dev
          </span>
        )}
        <ChevronsUpDown className="h-3.5 w-3.5 shrink-0 text-slate-400" />
      </button>

      {open && (
        <div className="absolute left-0 z-50 mt-2 w-80 rounded-xl border bg-slatecard p-1.5 shadow-2xl shadow-black/80">
          <div className="px-2.5 py-1.5 font-mono text-[10px] uppercase tracking-wider text-slate-500">Workspaces</div>
          <div className="max-h-72 space-y-1 overflow-y-auto">
            {workspaces.length === 0 && <div className="px-2.5 py-2 text-xs text-slate-500">No workspaces yet.</div>}
            {workspaces.map((w) => (
              <button
                key={w.id}
                onClick={() => { void selectWorkspace(w.id); setOpen(false); }}
                className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-surface ${
                  w.id === ws?.id ? "bg-surface" : ""
                }`}
              >
                <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md border border-indigo-500/30 bg-indigo-500/20 font-mono text-[10px] font-bold text-indigo-300">
                  {initials(w.name)}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-xs font-semibold text-white">{w.name}</span>
                  <span className="block truncate font-mono text-[10px] text-slate-500">{w.rootPath}</span>
                </span>
                {w.isSelfDev && <span className="font-mono text-[10px] text-cyan-300">Self-Dev</span>}
              </button>
            ))}
          </div>
          <div className="my-1 h-px bg-borderline" />
          <button
            onClick={() => { setOpen(false); void openFolderAsWorkspace(); }}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-xs text-slate-300 transition-colors hover:bg-surface hover:text-white"
          >
            <FolderPlus className="h-4 w-4 text-cyan-400" />
            Open folder as workspace…
          </button>
        </div>
      )}
    </div>
  );
}
