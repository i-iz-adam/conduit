import { useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import type { FileDiff } from "../../lib/ipc";

const ROW = {
  add: "bg-emerald-500/15 text-emerald-300",
  del: "bg-rose-500/15 text-rose-300",
  ctx: "text-slate-400",
  gap: "text-slate-600",
} as const;
const SIGN = { add: "+", del: "-", ctx: " ", gap: " " } as const;

/** Rows as sent on approval cards (already trimmed to the changed regions). */
export function DiffRows({ rows }: { rows: { k: "add" | "del" | "ctx" | "gap"; t: string }[] }) {
  return (
    <div className="max-h-64 overflow-auto rounded-lg border bg-[#0B0D10] py-1 font-mono text-[11px] leading-5">
      {rows.map((r, i) => (
        <div key={i} className={`flex whitespace-pre px-2 ${ROW[r.k]}`}>
          <span className="w-4 shrink-0 select-none opacity-70">{SIGN[r.k]}</span>
          <span className="select-text">{r.t}</span>
        </div>
      ))}
    </div>
  );
}

const STATUS_CHIP: Record<FileDiff["status"], string> = {
  added: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
  modified: "border-indigo-500/30 bg-indigo-500/15 text-indigo-300",
  deleted: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  renamed: "border-cyan-500/30 bg-cyan-500/15 text-cyan-300",
};

export function FileDiffCard({ file, defaultOpen }: { file: FileDiff; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  const Chevron = open ? ChevronDown : ChevronRight;
  return (
    <div className="overflow-hidden rounded-2xl border bg-slatecard">
      <button onClick={() => setOpen(!open)} className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-surface">
        <Chevron className="h-3.5 w-3.5 shrink-0 text-slate-500" />
        <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-slate-200">
          {file.oldPath && file.status === "renamed" ? `${file.oldPath} → ` : ""}{file.path}
        </span>
        <span className={`rounded border px-1.5 py-0.5 font-mono text-[9px] uppercase ${STATUS_CHIP[file.status]}`}>{file.status}</span>
        <span className="font-mono text-[10px] text-emerald-300">+{file.additions}</span>
        <span className="font-mono text-[10px] text-rose-300">-{file.deletions}</span>
      </button>
      {open && (
        <div className="overflow-x-auto border-t bg-[#0B0D10] font-mono text-[11px] leading-5">
          {file.binary && <div className="px-3 py-2 text-slate-500">Binary file</div>}
          {file.modeChange && <div className="px-3 py-1 text-slate-500">mode {file.modeChange}</div>}
          {file.hunks.map((h, i) => (
            <div key={i}>
              <div className="bg-indigo-500/10 px-3 py-0.5 text-indigo-300/80">{h.header}</div>
              {h.lines.map((l, j) => (
                <div key={j} className={`flex whitespace-pre ${ROW[l.kind]}`}>
                  <span className="w-10 shrink-0 select-none pr-1 text-right opacity-50">{l.oldNo ?? ""}</span>
                  <span className="w-10 shrink-0 select-none pr-2 text-right opacity-50">{l.newNo ?? ""}</span>
                  <span className="w-3 shrink-0 select-none opacity-70">{SIGN[l.kind]}</span>
                  <span className="select-text pr-3">{l.text}{l.noNewline ? "  ⏎ no newline at end of file" : ""}</span>
                </div>
              ))}
            </div>
          ))}
          {file.truncated && <div className="px-3 py-1 text-amber-300/80">Large file: only the first lines are shown</div>}
        </div>
      )}
    </div>
  );
}
