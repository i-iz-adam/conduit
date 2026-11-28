import type { CardBodyProps } from "../registry";
import { asText } from "../../../lib/cardData";
import { DiffRows } from "../../diff/DiffView";

type Row = { k: "add" | "del" | "ctx" | "gap"; t: string };

/** `write_file` / `str_replace` after they ran: the same rows the approval card showed, plus the outcome. */
export function CodeDiffCard({ card }: CardBodyProps) {
  const rows = (Array.isArray(card.data.rows) ? card.data.rows : []) as Row[];
  return (
    <div className="space-y-2 p-3">
      <div className="flex items-center gap-2 font-mono text-[11px]">
        {card.data.isNew === true && <span className="rounded border border-emerald-500/30 bg-emerald-500/15 px-1.5 py-0.5 text-[9px] uppercase text-emerald-300">new file</span>}
        <span className="ml-auto text-emerald-300">+{asText(card.data.additions)}</span>
        <span className="text-rose-300">-{asText(card.data.deletions)}</span>
      </div>
      {rows.length > 0 && <DiffRows rows={rows} />}
      {card.data.truncated === true && <div className="font-mono text-[10px] text-amber-300/80">Preview cut; the full change is larger.</div>}
      <div className="font-mono text-[10px] text-slate-500">{asText(card.data.output)}</div>
    </div>
  );
}
