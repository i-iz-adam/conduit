import { useState } from "react";
import { GitBranch, Plus, Trash2 } from "lucide-react";
import { useWorktrees } from "../../stores/worktrees";
import type { WorktreeView } from "../../lib/ipc";

function WorktreeCard({ w }: { w: WorktreeView }) {
  const { selectedId, select, useInChat, remove } = useWorktrees();
  const [confirm, setConfirm] = useState(false);
  const selected = selectedId === w.id;
  return (
    <div
      onClick={() => void select(w.id)}
      className={`cursor-pointer rounded-xl border p-3 transition-all ${selected ? "border-indigo-500/40 bg-indigo-500/10" : "bg-slatecard hover:bg-surface"}`}
    >
      <div className="flex items-center gap-2">
        <GitBranch className="h-3.5 w-3.5 shrink-0 text-cyan-300" />
        <span className="min-w-0 flex-1 truncate font-mono text-[11px] font-semibold text-slate-100">issue #{w.issueNumber}</span>
        {w.active && <span className="rounded border border-emerald-500/30 bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[9px] uppercase text-emerald-300">chat scope</span>}
        {!w.exists && <span className="rounded border border-rose-500/30 bg-rose-500/15 px-1.5 py-0.5 font-mono text-[9px] uppercase text-rose-300">missing</span>}
      </div>
      <div className="mt-1 truncate font-mono text-[10px] text-slate-400" title={w.path}>{w.branch}</div>
      <div className="truncate font-mono text-[10px] text-slate-500" title={w.path}>{w.dirName}</div>
      <div className="mt-1.5 flex items-center gap-2 font-mono text-[10px]">
        {w.clean ? <span className="text-slate-500">clean</span> : <span className="text-amber-300">{w.changedFiles} changed</span>}
        <span className="text-slate-600">base {w.baseSha.slice(0, 7)}</span>
      </div>
      {w.error && <div className="mt-1 text-[10px] text-rose-300">{w.error}</div>}
      <div className="mt-2 flex gap-1.5" onClick={(e) => e.stopPropagation()}>
        <button
          disabled={!w.exists}
          onClick={() => void useInChat(w.active ? null : w.id)}
          className="flex-1 rounded-lg border bg-obsidian px-2 py-1 text-[10px] font-semibold text-slate-200 hover:bg-surface disabled:opacity-40"
        >
          {w.active ? "Stop using in chat" : "Use in chat"}
        </button>
        {confirm ? (
          <>
            <button onClick={() => void remove(w.id, !w.clean, false)} className="rounded-lg border border-rose-500/40 bg-rose-500/15 px-2 py-1 text-[10px] font-semibold text-rose-300 hover:bg-rose-500/25">
              {w.clean ? "Remove" : "Discard & remove"}
            </button>
            <button onClick={() => void remove(w.id, !w.clean, true)} title="Also delete the conduit/ branch (unmerged commits are lost)" className="rounded-lg border border-rose-500/40 bg-rose-500/15 px-2 py-1 text-[10px] font-semibold text-rose-300 hover:bg-rose-500/25">+ branch</button>
            <button onClick={() => setConfirm(false)} className="rounded-lg border px-2 py-1 text-[10px] text-slate-400 hover:bg-surface">Cancel</button>
          </>
        ) : (
          <button onClick={() => setConfirm(true)} title="Remove worktree" className="rounded-lg border bg-obsidian p-1.5 text-slate-400 hover:text-rose-300"><Trash2 className="h-3 w-3" /></button>
        )}
      </div>
    </div>
  );
}

export function WorktreePanel() {
  const { worktrees, loading, create } = useWorktrees();
  const [issue, setIssue] = useState("");
  const n = Number(issue);
  const valid = Number.isInteger(n) && n > 0;
  return (
    <aside className="flex w-[300px] shrink-0 flex-col border-r bg-rail/60">
      <div className="border-b p-3">
        <div className="mb-2 font-mono text-[10px] uppercase tracking-wider text-slate-500">Isolated worktrees</div>
        <form
          onSubmit={(e) => { e.preventDefault(); if (valid) { void create(n); setIssue(""); } }}
          className="flex gap-2"
        >
          <input
            value={issue}
            onChange={(e) => setIssue(e.target.value.replace(/\D/g, ""))}
            placeholder="Issue #"
            inputMode="numeric"
            className="min-w-0 flex-1 rounded-lg border bg-obsidian px-2.5 py-1.5 font-mono text-[11px] text-slate-200 outline-none placeholder:text-slate-600 focus:border-indigo-500/50"
          />
          <button disabled={!valid} className="flex items-center gap-1 rounded-lg border border-indigo-500/30 bg-indigo-500/15 px-2.5 py-1.5 text-[11px] font-semibold text-indigo-300 hover:bg-indigo-500/25 disabled:opacity-40">
            <Plus className="h-3 w-3" /> New
          </button>
        </form>
        <p className="mt-2 text-[10px] leading-relaxed text-slate-500">
          Creates a sibling folder on branch <span className="font-mono">conduit/issue-N</span>. Your working folder is never touched.
        </p>
      </div>
      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto p-3">
        {loading && worktrees.length === 0 && <div className="font-mono text-[11px] text-slate-500">Loading…</div>}
        {!loading && worktrees.length === 0 && <div className="rounded-xl border border-dashed p-3 text-[11px] leading-relaxed text-slate-500">No worktrees yet. Enter an issue number to create one, then choose “Use in chat” so the agent can work inside it.</div>}
        {worktrees.map((w) => <WorktreeCard key={w.id} w={w} />)}
      </div>
    </aside>
  );
}
