import { useState } from "react";
import { Pin, RefreshCw } from "lucide-react";
import { ipc, type ConnectorInstance, type IssueSummary } from "../../lib/ipc";
import { useToasts } from "../../stores/toasts";
import { useApp } from "../../stores/app";
import { connectorErr } from "../../stores/connectors";
import { usePipeline } from "../../stores/pipeline";
import { inputCls } from "../ui/Modal";

/** Read-only look at the workspace repo's issues. "Pin to Workbench" puts the issue on the canvas as a card. */
export function IssueBrowser({ enabled }: { enabled: ConnectorInstance[] }) {
  const push = useToasts((s) => s.push);
  const setView = useApp((s) => s.setView);
  const [label, setLabel] = useState("conduit:auto");
  const [instance, setInstance] = useState<string>("");
  const [issues, setIssues] = useState<IssueSummary[] | null>(null);
  const [busy, setBusy] = useState(false);
  const runs = usePipeline((s) => s.runs);
  const assign = usePipeline((s) => s.assign);

  const load = async () => {
    setBusy(true);
    try {
      setIssues(await ipc.githubListIssues(label.trim() ? [label.trim()] : [], "open", instance || undefined));
    } catch (e) {
      setIssues(null);
      push(connectorErr(e), "rose");
    } finally {
      setBusy(false);
    }
  };

  const pin = async (n: number) => {
    try {
      await ipc.githubPin(n, instance || undefined);
      push(`Issue #${n} pinned to the Workbench`, "emerald");
      setView("workbench");
    } catch (e) {
      push(connectorErr(e), "rose");
    }
  };

  return (
    <div className="space-y-3 rounded-2xl border bg-slatecard p-4">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <div className="text-xs font-semibold text-white">Issues in this workspace's repository</div>
          <div className="text-[11px] text-slate-400">Assign sends an issue through the worktree, agent, verification and draft-PR loop.</div>
        </div>
        <div className="flex items-center gap-2">
          {enabled.length > 1 && (
            <select value={instance} onChange={(e) => setInstance(e.target.value)} className="rounded-lg border bg-obsidian px-2 py-1.5 font-mono text-[11px] text-slate-200">
              <option value="">default account</option>
              {enabled.map((i) => <option key={i.id} value={i.alias}>@{i.alias}</option>)}
            </select>
          )}
          <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="label (blank = all)" className={`${inputCls} w-40 font-mono text-[11px]`} />
          <button onClick={() => void load()} disabled={busy} className="flex items-center gap-1.5 rounded-lg bg-accent px-3 py-1.5 text-xs font-semibold text-white hover:bg-indigo-400 disabled:opacity-60">
            <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} /> Load
          </button>
        </div>
      </div>
      {issues && issues.length === 0 && <div className="rounded-lg border border-dashed px-3 py-4 text-center font-mono text-[11px] text-slate-500">No open issues{label.trim() ? ` with the label ${label.trim()}` : ""}.</div>}
      {issues && issues.length > 0 && (
        <div className="divide-y divide-[#232730] rounded-xl border bg-obsidian">
          {issues.map((i) => (
            <div key={i.number} className="flex items-center justify-between gap-3 px-3 py-2">
              <div className="min-w-0">
                <div className="truncate text-xs text-slate-100"><span className="font-mono text-cyan-300">#{i.number}</span> {i.title}</div>
                <div className="truncate font-mono text-[10px] text-slate-500">{i.labels.join(", ") || "no labels"} · {i.author} · {i.comments} comments</div>
              </div>
              <div className="flex shrink-0 gap-1.5">
                <button onClick={() => void pin(i.number)} className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5"><Pin className="h-3 w-3" /> Pin to Workbench</button>
                {(() => {
                  const r = runs.find((x) => x.issueNumber === i.number);
                  const working = !!r && ["queued", "preparing", "implementing", "verifying", "committing", "pushing", "opening_pr", "addressing"].includes(r.phase);
                  return (
                    <button disabled={working} onClick={() => void assign(i.number, instance || undefined)} title="Worktree, agent, verification, push and a DRAFT pull request (each external step asks first)" className="rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-1 text-[10px] font-semibold text-indigo-300 hover:bg-indigo-500/20 disabled:opacity-50">
                      {working ? `Working (${r!.phase})` : r?.prNumber ? `PR #${r.prNumber}` : r ? `Run: ${r.phase} (retry)` : "⚡ Assign to Conduit"}
                    </button>
                  );
                })()}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
