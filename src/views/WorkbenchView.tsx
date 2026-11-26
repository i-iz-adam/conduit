import { ChatPanel } from "../components/chat/ChatPanel";
import type { ReactNode } from "react";

/** Chat on the left; the canvas (cards, SVG connectors) arrives in later slices. */
export function WorkbenchView({ canvas }: { canvas: ReactNode }) {
  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 overflow-hidden">
      <ChatPanel />
      <section className="workbench-grid relative min-w-0 flex-1 overflow-y-auto">{canvas}</section>
    </div>
  );
}
