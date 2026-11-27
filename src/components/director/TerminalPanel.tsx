import { useEffect, useRef } from "react";
import { Square, Terminal } from "lucide-react";
import { useTerminal, type RunState } from "../../stores/terminal";

const CHIP: Record<RunState, string> = {
  running: "border-amber-500/30 bg-amber-500/15 text-amber-300",
  ok: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
  failed: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  timeout: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  cancelled: "border-slate-500/30 bg-slate-500/15 text-slate-300",
  error: "border-rose-500/30 bg-rose-500/15 text-rose-300",
};

/** Output-only terminal: every command the agent or a verification run executes streams here. */
export function TerminalPanel() {
  const { runs, cancel, clear } = useTerminal();
  const endRef = useRef<HTMLDivElement>(null);
  useEffect(() => { endRef.current?.scrollIntoView({ block: "end" }); }, [runs]);
  return (
    <div className="flex h-56 shrink-0 flex-col border-t bg-[#0B0D10]">
      <div className="flex items-center gap-2 border-b px-3 py-1.5">
        <Terminal className="h-3.5 w-3.5 text-cyan-300" />
        <span className="font-mono text-[10px] uppercase tracking-wider text-slate-500">Terminal output</span>
        <span className="font-mono text-[10px] text-slate-600">argv only, no shell</span>
        <button onClick={clear} className="ml-auto rounded border px-2 py-0.5 text-[10px] text-slate-400 hover:bg-surface">Clear</button>
      </div>
      <div className="min-h-0 flex-1 overflow-auto px-3 py-2 font-mono text-[11px] leading-5">
        {runs.length === 0 && <div className="text-slate-600">Nothing has run yet. Verification and agent commands appear here.</div>}
        {runs.map((r) => (
          <div key={r.runId} className="mb-3">
            <div className="flex items-center gap-2">
              <span className="text-cyan-300">$ {r.label}</span>
              <span className="truncate text-slate-600" title={r.cwd}>{r.cwd}</span>
              <span className={`rounded border px-1.5 py-0.5 text-[9px] uppercase ${CHIP[r.state]}`}>{r.state === "failed" ? `exit ${r.exitCode ?? "?"}` : r.state}</span>
              {r.durationMs !== null && <span className="text-[10px] text-slate-600">{(r.durationMs / 1000).toFixed(1)}s</span>}
              {r.state === "running" && (
                <button onClick={() => void cancel(r.runId)} className="ml-auto flex items-center gap-1 rounded border border-rose-500/40 bg-rose-500/15 px-2 py-0.5 text-[10px] text-rose-300 hover:bg-rose-500/25">
                  <Square className="h-2.5 w-2.5 fill-current" /> Stop
                </button>
              )}
            </div>
            {r.truncated && <div className="text-[10px] text-amber-300/70">[earlier output trimmed]</div>}
            <pre className="select-text whitespace-pre-wrap break-words text-slate-300">{r.text}</pre>
          </div>
        ))}
        <div ref={endRef} />
      </div>
    </div>
  );
}
