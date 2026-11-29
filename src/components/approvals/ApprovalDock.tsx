import { useState } from "react";
import { Check, ShieldAlert, X } from "lucide-react";
import { useApprovals } from "../../stores/approvals";
import type { ApprovalDetail, ApprovalRequest } from "../../lib/ipc";
import { DiffRows } from "../diff/DiffView";
import { styleOf } from "../connections/colors";

const CATEGORY_LABEL: Record<string, string> = {
  file_write: "File write",
  terminal: "Terminal execution",
  git: "Git commit",
  github: "GitHub write",
};

function Detail({ d }: { d: ApprovalDetail }) {
  switch (d.kind) {
    case "diff": {
      const x = d as Extract<ApprovalDetail, { kind: "diff" }>;
      return (
        <div className="space-y-1.5">
          <div className="flex items-center gap-2 font-mono text-[11px] text-slate-200">
            <span className="truncate">{x.path}</span>
            {x.isNew && <span className="rounded border border-emerald-500/30 bg-emerald-500/15 px-1.5 py-0.5 text-[9px] uppercase text-emerald-300">new file</span>}
            <span className="ml-auto text-emerald-300">+{x.additions}</span>
            <span className="text-rose-300">-{x.deletions}</span>
          </div>
          <DiffRows rows={x.rows} />
          {x.truncated && <div className="font-mono text-[10px] text-amber-300/80">Preview cut; the full change is larger.</div>}
        </div>
      );
    }
    case "command": {
      const x = d as Extract<ApprovalDetail, { kind: "command" }>;
      return (
        <div className="space-y-1">
          <div className="select-text break-all rounded-lg border bg-[#0B0D10] px-2.5 py-2 font-mono text-[11px] text-cyan-300">$ {x.display}</div>
          <div className="font-mono text-[10px] text-slate-500">in {x.cwd} · timeout {x.timeoutSecs}s · no shell</div>
        </div>
      );
    }
    case "verify": {
      const x = d as Extract<ApprovalDetail, { kind: "verify" }>;
      return (
        <div className="space-y-1">
          {x.steps.map((s) => (
            <div key={s.name} className="select-text break-all rounded-lg border bg-[#0B0D10] px-2.5 py-1.5 font-mono text-[11px] text-cyan-300">
              $ {s.argv.join(" ")} <span className="text-slate-500">({s.cwd})</span>
            </div>
          ))}
        </div>
      );
    }
    case "commit": {
      const x = d as Extract<ApprovalDetail, { kind: "commit" }>;
      return (
        <div className="space-y-1.5">
          <div className="select-text whitespace-pre-wrap rounded-lg border bg-[#0B0D10] px-2.5 py-2 text-[11px] text-slate-200">{x.message}</div>
          <div className="max-h-28 overflow-auto font-mono text-[10px] text-slate-400">
            {x.files.map((f) => <div key={f.path}><span className="text-amber-300">{f.code}</span> {f.path}</div>)}
          </div>
          <div className="font-mono text-[10px] text-slate-500">on {x.branch} · never pushed</div>
        </div>
      );
    }
    case "github": {
      const x = d as Extract<ApprovalDetail, { kind: "github" }>;
      const st = styleOf(x.instance.colorTag);
      return (
        <div className="space-y-1.5">
          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-slate-300">
            <span>Comment on {x.repo}#{x.number} as</span>
            <span className={`rounded-full border px-2 py-0.5 text-[10px] ${st.pill}`}>@github:{x.instance.alias}{x.instance.identity ? ` (${x.instance.identity})` : ""}</span>
          </div>
          <div className="max-h-40 select-text overflow-auto whitespace-pre-wrap rounded-lg border bg-[#0B0D10] px-2.5 py-2 text-[11px] text-slate-200">{x.body}</div>
          <div className="font-mono text-[10px] text-slate-500">posted publicly to GitHub once approved</div>
        </div>
      );
    }
    case "github_action": {
      const x = d as Extract<ApprovalDetail, { kind: "github_action" }>;
      const st = styleOf(x.instance.colorTag);
      return (
        <div className="space-y-1.5">
          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-slate-200">
            <span className="font-semibold">{x.title}</span>
            <span className="text-slate-500">{x.repo}{x.number ? `#${x.number}` : ""} as</span>
            <span className={`rounded-full border px-2 py-0.5 text-[10px] ${st.pill}`}>@github:{x.instance.alias}{x.instance.identity ? ` (${x.instance.identity})` : ""}</span>
          </div>
          <div className={`select-text space-y-0.5 rounded-lg border px-2.5 py-2 font-mono text-[11px] ${x.danger ? "border-rose-500/30 bg-rose-500/5 text-rose-100" : "bg-[#0B0D10] text-slate-300"}`}>{x.lines.map((l, i) => <div key={i} className="whitespace-pre-wrap">{l}</div>)}</div>
          {x.body ? <div className="max-h-32 select-text overflow-auto whitespace-pre-wrap rounded-lg border bg-[#0B0D10] px-2.5 py-2 text-[11px] text-slate-200">{x.body}</div> : null}
          {x.comments && x.comments.length > 0 && <div className="max-h-28 select-text space-y-0.5 overflow-auto font-mono text-[10px] text-slate-400">{x.comments.map((c, i) => <div key={i}><span className="text-cyan-300">{c.path}:{c.line}</span> {c.body}</div>)}</div>}
          <div className="font-mono text-[10px] text-slate-500">leaves this machine once approved</div>
        </div>
      );
    }
    default:
      return <pre className="max-h-40 overflow-auto rounded-lg border bg-[#0B0D10] p-2 font-mono text-[10px] text-slate-400">{JSON.stringify(d, null, 2)}</pre>;
  }
}

function ApprovalCard({ req }: { req: ApprovalRequest }) {
  const respond = useApprovals((s) => s.respond);
  const [reason, setReason] = useState("");
  return (
    <div className="toast-enter w-[420px] max-w-[92vw] rounded-2xl border border-amber-500/30 bg-slatecard p-3.5 shadow-2xl shadow-black/60">
      <div className="mb-2 flex items-center gap-2">
        <ShieldAlert className="h-4 w-4 text-amber-300" />
        <span className="text-xs font-semibold text-white">Approval needed</span>
        <span className="rounded border border-amber-500/30 bg-amber-500/15 px-1.5 py-0.5 font-mono text-[9px] uppercase text-amber-300">{CATEGORY_LABEL[req.category] ?? req.category}</span>
        <span className="ml-auto font-mono text-[10px] text-slate-500">{req.tool}</span>
      </div>
      <Detail d={req.detail} />
      {req.root && req.category !== "github" && <div className="mt-2 truncate font-mono text-[10px] text-slate-500" title={req.root}>worktree: {req.root}</div>}
      <input
        value={reason}
        onChange={(e) => setReason(e.target.value)}
        placeholder="Optional: tell the agent why not"
        className="mt-2.5 w-full rounded-lg border bg-obsidian px-2.5 py-1.5 text-[11px] text-slate-200 outline-none placeholder:text-slate-600 focus:border-indigo-500/50"
      />
      <div className="mt-2.5 flex gap-2">
        <button onClick={() => void respond(req.id, true)} className="flex flex-1 items-center justify-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-400">
          <Check className="h-3.5 w-3.5" /> Approve
        </button>
        <button onClick={() => void respond(req.id, false, reason)} className="flex flex-1 items-center justify-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/15 px-3 py-1.5 text-xs font-semibold text-rose-300 hover:bg-rose-500/25">
          <X className="h-3.5 w-3.5" /> Deny
        </button>
      </div>
    </div>
  );
}

/** Floating stack of pending approvals, visible from every view so a waiting agent is never invisible. */
export function ApprovalDock() {
  const pending = useApprovals((s) => s.pending);
  if (pending.length === 0) return null;
  return (
    <div className="fixed bottom-4 right-4 z-50 flex max-h-[85vh] flex-col gap-2.5 overflow-y-auto">
      {pending.map((p) => <ApprovalCard key={p.id} req={p} />)}
    </div>
  );
}
