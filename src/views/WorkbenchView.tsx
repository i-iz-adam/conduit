import type { ReactNode } from "react";
import { ChatPanel } from "../components/chat/ChatPanel";
import { CardCanvas } from "../components/workbench/CardCanvas";
import { ContextGraph } from "../components/workbench/ContextGraph";
import { WorkbenchHeader } from "../components/workbench/WorkbenchHeader";

/** Header (mode toggle) over: Conductor chat | card canvas with connector lines | collapsible Context Graph. */
export function WorkbenchView({ empty }: { empty: ReactNode }) {
  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      <WorkbenchHeader />
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <ChatPanel />
        <section className="workbench-grid relative min-w-0 flex-1 overflow-auto"><CardCanvas empty={empty} /></section>
        <ContextGraph />
      </div>
    </div>
  );
}
