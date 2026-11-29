import { useEffect } from "react";
import { IconRail } from "./components/rail/IconRail";
import { TopBar } from "./components/shell/TopBar";
import { ViewRouter } from "./views/ViewRouter";
import { startTerminalEvents } from "./stores/terminal";
import { startApprovalEvents } from "./stores/approvals";
import { startPipelineEvents } from "./stores/pipeline";
import { startWorktreeEvents } from "./stores/worktrees";
import { ApprovalDock } from "./components/approvals/ApprovalDock";
import { useApp } from "./stores/app";
import { Toasts } from "./components/ui/Toasts";
import { startRouterEvents } from "./stores/router";
import { startChatEvents } from "./stores/chat";
import { startCardEvents } from "./stores/cards";
import { startConnectorEvents } from "./stores/connectors";

export default function App() {
  const { init, ready, error } = useApp();
  useEffect(() => { void init(); }, [init]);
  useEffect(() => {
    let cleanup: Array<() => void> = [];
    let cancelled = false;
    void Promise.all([startRouterEvents(), startChatEvents(), startTerminalEvents(), startApprovalEvents(), startWorktreeEvents(), startCardEvents(), startConnectorEvents(), startPipelineEvents()]).then((fns) => {
      if (cancelled) fns.forEach((f) => f()); else cleanup = fns;
    }).catch(() => undefined);
    return () => { cancelled = true; cleanup.forEach((f) => f()); };
  }, []);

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
      <ApprovalDock />
      <Toasts />
    </div>
  );
}
