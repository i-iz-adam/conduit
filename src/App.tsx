import { useEffect } from "react";
import { IconRail } from "./components/rail/IconRail";
import { TopBar } from "./components/shell/TopBar";
import { ViewRouter } from "./views/ViewRouter";
import { useApp } from "./stores/app";

export default function App() {
  const { init, ready, error } = useApp();
  useEffect(() => { void init(); }, [init]);

  if (!ready) {
    return <div className="flex h-full items-center justify-center font-mono text-xs text-slate-500">Starting Conduit…</div>;
  }

  return (
    <div className="flex h-full w-full flex-col bg-obsidian text-slate-200">
      <TopBar />
      {error && (
        <div className="shrink-0 border-b border-rose-500/30 bg-rose-500/10 px-4 py-1.5 font-mono text-[11px] text-rose-300">
          {error}
        </div>
      )}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <IconRail />
        <ViewRouter />
      </div>
    </div>
  );
}
