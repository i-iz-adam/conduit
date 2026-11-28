import type { CardBodyProps } from "../registry";
import { argsOf, asText } from "../../../lib/cardData";
import { EditableField } from "../EditableField";

/** Fallback for any tool that only set `card_mode`: editable string arguments plus the output. */
export function GenericCard({ card, edit, compact }: CardBodyProps) {
  const args = Object.entries(argsOf(card.data)).filter(([, v]) => typeof v === "string") as [string, string][];
  const output = asText(card.data.output);
  if (compact) return <div className="truncate px-3 py-2 font-mono text-[11px] text-slate-300">{output.split("\n")[0] || card.title}</div>;
  return (
    <div className="space-y-2 p-3">
      {args.map(([k, v]) => <EditableField key={k} label={k} value={v} onCommit={(nv) => edit(`/args/${k}`, nv)} />)}
      {output && <pre className="max-h-40 select-text overflow-auto whitespace-pre-wrap break-words rounded-lg border bg-[#0B0D10] p-2 font-mono text-[11px] text-slate-300">{output}</pre>}
    </div>
  );
}
