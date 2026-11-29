import { useState } from "react";
import { Ban, ExternalLink, FolderGit2, Play, RotateCcw, Trash2 } from "lucide-react";
import { ipc, type IssueRun } from "../../lib/ipc";
import { isActive, pipelineErr, usePipeline } from "../../stores/pipeline";
import { useWorktrees } from "../../stores/worktrees";
import { useApp } from "../../stores/app";
import { useToasts } from "../../stores/toasts";

const TONE: Record<string, string> = {
  done: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
  merged: "border-cyan-500/30 bg-cyan-500/15 text-cyan-300",
  failed: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  attention: "border-amber-500/30 bg-amber-500/15 text-amber-300",
  interrupted: "border-amber-500/30 bg-amber-500/15 text-amber-300",
  cancelled: "border-slate-500/30 bg-slate-500/15 text-slate-300",
};
const LABEL: Record<string, string> = { opening_pr: "opening PR", attention: "needs you" };
const STEPS = ["preparing", "implementing", "verifying", "committing", "pushing", "opening_pr", "done"];

function Stepper({ phase }: { phase: string }) {
  const at = phase === "addressing" ? STEPS.indexOf("implementing") : STEPS.indexOf(phase);
  return (
    <div className="flex gap-0.5">
      {STEPS.map((s, i) => <div key={s} title={LABEL[s] ?? s} className={`h-1 flex-1 rounded-full ${at < 0 ? "bg-[#232730]" : i < at ? "bg-emerald-400/70" : i === at ? (phase === "done" ? "bg-emerald-400" : "animate-pulse bg-indigo-400") : "bg-[#232730]"}`} />)}
    </div>
  );
}

function RunRow({ run }: { run: IssueRun }) {
  const push = useToasts((s) => s.push);
  const activity = usePipeline((s) => s.activity[run.id]);
  const select = useWorktrees((s) => s.select);
  const refreshWt = useWorktrees((s) => s.refresh);
  const setView = useApp((s) => s.setView);
  const [open, setOpen] = useState(false);
  const active = isActive(run);
  const guard = async (fn: () => Promise<unknown>) => { try { await fn(); } catch (e) { push(pipelineErr(e), "rose"); } };
  return (
    <div className="space-y-1.5 rounded-xl border bg-obsidian p-2.5">
      <div className="flex items-center gap-2">
        <span className="font-mono text-[11px] text-cyan-300">#{run.issueNumber}</span>
        <span className="min-w-0 flex-1 truncate text-xs text-slate-100">{run.title || "(loading the issue)"}</span>
        <span className={`shrink-0 rounded-full border px-2 py-0.5 font-mono text-[9px] ${TONE[run.phase] ?? "border-indigo-500/30 bg-indigo-500/15 text-indigo-300"}`}>{LABEL[run.phase] ?? run.phase}</span>
      </div>
      <Stepper phase={run.phase} />
      <div className="select-text text-[11px] text-slate-400">{run.detail}{active && activity ? <span className="font-mono text-slate-600"> · {activity}</span> : null}</div>
      <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10px] text-slate-500">
        <span>{run.trigger === "label" ? "from label" : "manual"}</span><span>·</span><span>{run.turns} turns</span><span>·</span><span>{run.attempts} verifications</span>
        {run.rounds > 0 && <><span>·</span><span>{run.rounds} review round{run.rounds === 1 ? "" : "s"}</span></>}
        {run.prNumber && <><span>·</span><span className="text-emerald-300">PR #{run.prNumber}</span></>}
      </div>
      <div className="flex flex-wrap gap-1.5">
        {active && <button onClick={() => void guard(() => ipc.pipelineCancel(run.id))} className="flex items-center gap-1 rounded-md border border-rose-500/30 px-2 py-1 text-[10px] text-rose-300 hover:bg-rose-500/10"><Ban className="h-3 w-3" /> Stop</button>}
        {!active && !["done", "merged"].includes(run.phase) && <button onClick={() => void guard(() => ipc.pipelineResume(run.id))} className="flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-1 text-[10px] font-semibold text-indigo-300 hover:bg-indigo-500/20"><Play className="h-3 w-3" /> Resume</button>}
        {run.worktreeId && <button onClick={() => void guard(async () => { await refreshWt(); await select(run.worktreeId); })} className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5"><FolderGit2 className="h-3 w-3" /> Open worktree</button>}
        {run.prNumber && <button onClick={() => setView("workbench")} className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5"><ExternalLink className="h-3 w-3" /> PR card on Workbench</button>}
        {!active && <button onClick={() => void guard(() => ipc.pipelineForget(run.id))} title="Forget this run (keeps the worktree and branch). The autopilot may pick the issue up again." className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-500 hover:bg-white/5"><Trash2 className="h-3 w-3" /></button>}
        <button onClick={() => setOpen(!open)} className="ml-auto flex items-center gap-1 rounded-md px-2 py-1 text-[10px] text-slate-500 hover:text-slate-300"><RotateCcw className="h-3 w-3" /> log</button>
      </div>
      {open && <div className="max-h-36 select-text overflow-auto rounded-lg border bg-[#0B0D10] p-2 font-mono text-[10px] text-slate-400">{run.log.length === 0 ? "(empty)" : run.log.slice().reverse().map((l, i) => <div key={i}><span className="text-slate-600">{new Date(l.ts * 1000).toLocaleTimeString()}</span> {l.msg}</div>)}</div>}
    </div>
  );
}

/** Issue-to-PR runs of the active workspace, newest first. */
export function RunsPanel() {
  const runs = usePipeline((s) => s.runs);
  if (runs.length === 0) return null;
  return (
    <div className="space-y-2 rounded-2xl border bg-slatecard p-3">
      <div className="font-mono text-[10px] uppercase tracking-wider text-slate-500">Issue runs · one at a time, each external step asks you first</div>
      {runs.slice(0, 12).map((r) => <RunRow key={r.id} run={r} />)}
    </div>
  );
}
