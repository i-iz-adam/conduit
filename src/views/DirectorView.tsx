import { useEffect, useState } from "react";
import { GitCommitHorizontal, RefreshCw } from "lucide-react";
import { useActiveWorkspace } from "../stores/app";
import { useWorktrees } from "../stores/worktrees";
import { FileDiffCard } from "../components/diff/DiffView";
import { WorktreePanel } from "../components/director/WorktreePanel";
import { VerifyCard } from "../components/director/VerifyCard";
import { TerminalPanel } from "../components/director/TerminalPanel";
import { RunsPanel } from "../components/director/RunsPanel";

function CommitBar() {
  const { selectedId, worktrees, diff, commit } = useWorktrees();
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const wt = worktrees.find((w) => w.id === selectedId);
  if (!wt) return null;
  return (
    <form
      onSubmit={async (e) => {
        e.preventDefault();
        if (!msg.trim()) return;
        setBusy(true);
        if (await commit(msg)) setMsg("");
        setBusy(false);
      }}
      className="flex items-center gap-2 rounded-2xl border bg-slatecard p-2.5"
    >
      <GitCommitHorizontal className="h-4 w-4 shrink-0 text-indigo-300" />
      <input
        value={msg}
        onChange={(e) => setMsg(e.target.value)}
        placeholder={`Commit message (on ${wt.branch})`}
        className="min-w-0 flex-1 bg-transparent font-mono text-[11px] text-slate-200 outline-none placeholder:text-slate-600"
      />
      <button disabled={busy || !msg.trim() || wt.clean} className="rounded-lg bg-accent px-3 py-1 text-[11px] font-semibold text-white hover:bg-indigo-400 disabled:opacity-40">
        {busy ? "Committing…" : "Commit all"}
      </button>
      <span className="font-mono text-[10px] text-slate-500">{diff ? `${diff.files.length} files` : ""}</span>
    </form>
  );
}

export function DirectorView() {
  const ws = useActiveWorkspace();
  const { refresh, loadConfig, selectedId, worktrees, diff, diffLoading, diffError, loadDiff } = useWorktrees();
  const wt = worktrees.find((w) => w.id === selectedId);

  useEffect(() => { void refresh(); void loadConfig(); }, [refresh, loadConfig, ws?.id]);

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1">
        <WorktreePanel />
        <section className="workbench-grid min-w-0 flex-1 overflow-y-auto p-5">
          {!ws && <div className="font-mono text-xs text-slate-500">Open a workspace folder with the switcher first.</div>}
          {ws && <div className="mx-auto mb-4 max-w-4xl"><RunsPanel /></div>}
          {ws && !wt && <div className="font-mono text-xs text-slate-500">Create or select a worktree on the left.</div>}
          {wt && (
            <div className="mx-auto max-w-4xl space-y-4">
              <div className="flex items-center gap-3">
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-semibold text-white">Issue #{wt.issueNumber} · <span className="font-mono text-cyan-300">{wt.branch}</span></div>
                  <div className="truncate font-mono text-[10px] text-slate-500" title={wt.path}>{wt.path}</div>
                </div>
                <button onClick={() => { void loadDiff(); void refresh(); }} className="flex items-center gap-1.5 rounded-lg border bg-slatecard px-3 py-1.5 text-[11px] font-semibold text-slate-300 hover:bg-surface">
                  <RefreshCw className={`h-3 w-3 ${diffLoading ? "animate-spin" : ""}`} /> Refresh
                </button>
              </div>

              <VerifyCard />
              <CommitBar />

              <div className="flex items-center gap-2 font-mono text-[10px] uppercase tracking-wider text-slate-500">
                Changes vs base {wt.baseSha.slice(0, 7)}
                {diff && <span className="text-emerald-300">+{diff.additions}</span>}
                {diff && <span className="text-rose-300">-{diff.deletions}</span>}
              </div>
              {diffError && <div className="rounded-xl border border-rose-500/30 bg-rose-500/10 p-3 text-[11px] text-rose-300">{diffError}</div>}
              {diff && diff.files.length === 0 && <div className="rounded-xl border border-dashed p-4 text-[11px] text-slate-500">No changes yet. Select this worktree for chat and ask the agent to make a change, or edit it yourself.</div>}
              {diff?.truncated && <div className="text-[11px] text-amber-300">The diff is very large and was cut; commit and use git for the rest.</div>}
              <div className="space-y-2.5">
                {diff?.files.map((f, i) => <FileDiffCard key={f.path} file={f} defaultOpen={i < 3} />)}
              </div>
            </div>
          )}
        </section>
      </div>
      <TerminalPanel />
    </div>
  );
}
