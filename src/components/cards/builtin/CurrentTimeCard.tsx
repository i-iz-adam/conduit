import type { CardBodyProps } from "../registry";
import { asText } from "../../../lib/cardData";
import { EditableField } from "../EditableField";

/** `current_time` as a source node. Editing the time rewrites every card live-bound to it (e.g. an event's start). */
export function CurrentTimeCard({ card, edit, compact }: CardBodyProps) {
  const iso = asText(card.data.iso);
  const d = new Date(iso);
  const local = Number.isNaN(d.getTime()) ? null : d.toLocaleString();
  return (
    <div className={compact ? "space-y-1 p-2.5" : "space-y-2 p-3"}>
      <EditableField value={iso} onCommit={(v) => edit("/iso", v)} label="iso" />
      {local && <div className="pl-16 font-mono text-[10px] text-cyan-300/80">{local} local</div>}
    </div>
  );
}
