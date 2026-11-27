import { CheckCircle2, CircleDashed, Loader2, MinusCircle, XCircle } from "lucide-react";
import { useWorktrees } from "../../stores/worktrees";
import type { StepResult, StepStatus } from "../../lib/ipc";

const STATUS: Record<StepStatus, { label: string; chip: string; Icon: typeof XCircle }> = {
  passed: { label: "passed", chip: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300", Icon: CheckCircle2 },
  failed: { label: "failed", chip: "border-rose-500/30 bg-rose-500/15 text-rose-300", Icon: XCircle },
  timed_out: { label: "timed out", chip: "border-rose-500/30 bg-rose-500/15 text-rose-300", Icon: XCircle },
  error: { label: "could not run", chip: "border-rose-500/30 bg-rose-500/15 text-rose-300", Icon: XCircle },
  cancelled: { label: "cancelled", chip: "border-amber-500/30 bg-amber-500/15 text-amber-300", Icon: MinusCircle },
  skipped: { label: "skipped", chip: "border-slate-500/30 bg-slate-500/15 text-slate-300", Icon: MinusCircle },
};

function Step({ r }: { r: StepResult }) {
  const st = STATUS[r.status];
  return (
    <div className="rounded-xl border bg-obsidian p-2.5">
      <div className="flex items-center gap-2">
        <st.Icon className="h-3.5 w-3.5 shrink-0" />
        <span className="font-mono text-[11px] font-semibold text-slate-100">{r.name}</span>
        <span className={`rounded border px-1.5 py-0.5 font-mono text-[9px] uppercase ${st.chip}`}>{st.label}</span>
        {r.errorCount > 0 && <span className="font-mono text-[10px] text-rose-300">{r.errorCount} error{r.errorCount === 1 ? "" : "s"}</span>}
        {r.warningCount > 0 && <span className="font-mono text-[10px] text-amber-300">{r.warningCount} warning{r.warningCount === 1 ? "" : "s"}</span>}
        {r.durationMs > 0 && <span className="ml-auto font-mono text-[10px] text-slate-500">{(r.durationMs / 1000).toFixed(1)}s</span>}
      </div>
      {r.note && <div className="mt-1.5 text-[11px] text-slate-400">{r.note}</div>}
      {r.errors.length > 0 && (
        <div className="mt-2 max-h-56 space-y-1 overflow-auto">
          {r.errors.map((e, i) => (
            <div key={i} className="select-text rounded-lg bg-rose-500/10 px-2 py-1 font-mono text-[11px] text-rose-200">
              <span className="text-rose-300">{e.file ? `${e.file}${e.line ? `:${e.line}` : ""}${e.column ? `:${e.column}` : ""}` : "(no location)"}</span>
              {e.code && <span className="text-rose-300/70"> [{e.code}]</span>} {e.message}
            </div>
          ))}
        </div>
      )}
      {r.errors.length === 0 && r.tail && r.status !== "passed" && r.status !== "skipped" && (
        <pre className="mt-2 max-h-40 select-text overflow-auto whitespace-pre-wrap rounded-lg bg-[#0B0D10] p-2 font-mono text-[10px] text-slate-400">{r.tail}</pre>
      )}
    </div>
  );
}

export function VerifyCard() {
  const { verifying, liveSteps, report, runVerify, installDeps, selectedId } = useWorktrees();
  const steps: (StepResult | { id: string; name: string; pending: true })[] = report ? report.steps : liveSteps.map((l) => l.result ?? { id: l.id, name: l.name, pending: true as const });
  const needsDeps = report?.steps.some((s) => s.note?.includes("pnpm install --frozen-lockfile"));
  return (
    <div className="rounded-2xl border bg-slatecard p-3.5">
      <div className="flex items-center gap-2">
        <div className="text-xs font-semibold text-white">Verification gate</div>
        {report && <span className={`rounded border px-1.5 py-0.5 font-mono text-[9px] uppercase ${report.ok ? STATUS.passed.chip : STATUS.failed.chip}`}>{report.ok ? "all green" : "failing"}</span>}
        <div className="ml-auto flex gap-2">
          <button disabled={!selectedId || verifying} onClick={() => void runVerify(false)} className="rounded-lg border border-indigo-500/30 bg-indigo-500/15 px-3 py-1 text-[11px] font-semibold text-indigo-300 hover:bg-indigo-500/25 disabled:opacity-40">
            {verifying ? "Running…" : "Run verification"}
          </button>
          <button disabled={!selectedId || verifying} onClick={() => void runVerify(true)} className="rounded-lg border bg-obsidian px-3 py-1 text-[11px] font-semibold text-slate-300 hover:bg-surface disabled:opacity-40">+ build</button>
        </div>
      </div>
      <div className="mt-2.5 space-y-2">
        {steps.length === 0 && <div className="text-[11px] leading-relaxed text-slate-500">Runs cargo check, cargo test and pnpm typecheck as argv commands (no shell) inside the selected worktree and lists errors by file and line. Steps are auto-detected from the project.</div>}
        {steps.map((s) =>
          "pending" in s ? (
            <div key={s.id} className="flex items-center gap-2 rounded-xl border bg-obsidian p-2.5 font-mono text-[11px] text-slate-400">
              {verifying ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <CircleDashed className="h-3.5 w-3.5" />} {s.name}
            </div>
          ) : <Step key={s.id} r={s} />,
        )}
      </div>
      {needsDeps && (
        <button onClick={() => void installDeps()} className="mt-2.5 rounded-lg border border-cyan-500/30 bg-cyan-500/10 px-3 py-1 text-[11px] font-semibold text-cyan-300 hover:bg-cyan-500/20">
          Run pnpm install --frozen-lockfile
        </button>
      )}
    </div>
  );
}
