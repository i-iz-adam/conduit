import type { CardBodyProps } from "../registry";
import { asText } from "../../../lib/cardData";
import { EditableField } from "../EditableField";

/** `read_file` as a source node: the path (editable) and the first lines that were read. */
export function FileReadCard({ card, edit, compact }: CardBodyProps) {
  const path = asText(card.data.path);
  return (
    <div className={compact ? "space-y-1 p-2.5" : "space-y-2 p-3"}>
      <EditableField value={path} onCommit={(v) => edit("/path", v)} label="path" />
      <div className="pl-16 font-mono text-[10px] text-slate-500">{asText(card.data.lines)} lines read</div>
      {!compact && <pre className="max-h-32 select-text overflow-auto rounded-lg border bg-[#0B0D10] p-2 font-mono text-[11px] leading-5 text-slate-400">{asText(card.data.excerpt)}</pre>}
    </div>
  );
}
