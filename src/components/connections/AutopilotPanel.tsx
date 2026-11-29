import { useEffect, useState } from "react";
import { Database, RefreshCw, TriangleAlert, Zap } from "lucide-react";
import { ipc, type AutopilotConfig, type ConnectorInstance, type SyncReport } from "../../lib/ipc";
import { pipelineErr, usePipeline } from "../../stores/pipeline";
import { useToasts } from "../../stores/toasts";
import { inputCls } from "../ui/Modal";

/** Autopilot (label trigger) and the issue memory index. Off by default; per workspace. */
export function AutopilotPanel({ enabled }: { enabled: ConnectorInstance[] }) {
  const push = useToasts((s) => s.push);
  const view = usePipeline((s) => s.autopilot);
  const load = usePipeline((s) => s.loadAutopilot);
  const [cfg, setCfg] = useState<AutopilotConfig | null>(null);
  const [busy, setBusy] = useState("");
  const [sync, setSync] = useState<SyncReport | null>(null);

  useEffect(() => { void load(); }, [load]);
  useEffect(() => { if (view) setCfg(view.config); }, [view]);
  if (!cfg || !view) return null;

  const save = async (next: AutopilotConfig) => {
    setBusy("save");
    try {
      const v = await ipc.autopilotSet(next);
      setCfg(v.config);
      usePipeline.setState({ autopilot: v });
    } catch (e) {
      push(pipelineErr(e), "rose");
    } finally {
      setBusy("");
    }
  };
  const run = async (name: string, fn: () => Promise<unknown>, ok: (r: never) => string) => {
    setBusy(name);
    try { push(ok((await fn()) as never), "emerald"); } catch (e) { push(pipelineErr(e), "rose"); } finally { setBusy(""); void load(); }
  };
  const last = view.last;
  const risky = cfg.enabled && (view.terminalIsAuto || view.fileWriteIsAuto);

  return (
    <div className="space-y-3 rounded-2xl border bg-slatecard p-4">
      <div className="flex items-center gap-2">
        <Zap className="h-4 w-4 text-indigo-300" />
        <div className="min-w-0 flex-1">
          <div className="text-xs font-semibold text-white">Autopilot: work issues by label</div>
          <div className="text-[11px] text-slate-400">Polls GitHub for open issues with the trigger label and starts a run for each new one. Runs one at a time; pushing and opening the PR still ask you.</div>
        </div>
        <button role="switch" aria-checked={cfg.enabled} disabled={busy === "save"} onClick={() => void save({ ...cfg, enabled: !cfg.enabled })} className={`relative h-5 w-9 shrink-0 rounded-full transition-colors ${cfg.enabled ? "bg-accent" : "bg-[#2a2f3a]"}`}>
          <span className={`absolute top-0.5 h-4 w-4 rounded-full bg-white transition-all ${cfg.enabled ? "left-[18px]" : "left-0.5"}`} />
        </button>
      </div>
      <div className="flex flex-wrap items-end gap-3">
        <label className="space-y-1 text-[10px] text-slate-400">Label
          <input value={cfg.label} onChange={(e) => setCfg({ ...cfg, label: e.target.value })} onBlur={() => void save(cfg)} className={`${inputCls} block w-40 font-mono text-[11px]`} />
        </label>
        <label className="space-y-1 text-[10px] text-slate-400">Every
          <select value={cfg.intervalSecs} onChange={(e) => void save({ ...cfg, intervalSecs: Number(e.target.value) })} className="block rounded-lg border bg-obsidian px-2 py-1.5 font-mono text-[11px] text-slate-200">
            {[60, 120, 300, 600, 1800, 3600].map((s) => <option key={s} value={s}>{s < 3600 ? `${s / 60} min` : "1 hour"}</option>)}
          </select>
        </label>
        <label className="space-y-1 text-[10px] text-slate-400">Account
          <select value={cfg.instance ?? ""} onChange={(e) => void save({ ...cfg, instance: e.target.value || null })} className="block rounded-lg border bg-obsidian px-2 py-1.5 font-mono text-[11px] text-slate-200">
            <option value="">workspace default</option>
            {enabled.map((i) => <option key={i.id} value={i.alias}>@{i.alias}</option>)}
          </select>
        </label>
        <button disabled={!!busy} onClick={() => void run("poll", () => ipc.autopilotPollNow(), (r: { found: number; started: number[]; known: number; error: string | null }) => r.error ? `Poll: ${r.error}` : `Found ${r.found} labelled issue${r.found === 1 ? "" : "s"}; started ${r.started.length}, ${r.known} already known`)} className="flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-[11px] font-semibold text-slate-300 hover:bg-white/5 disabled:opacity-50"><RefreshCw className={`h-3 w-3 ${busy === "poll" ? "animate-spin" : ""}`} /> Poll now</button>
      </div>
      {risky && (
        <div className="flex gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 p-2.5 text-[11px] text-amber-200">
          <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span>{view.terminalIsAuto ? "Terminal commands are set to run without asking" : "File writes are set to run without asking"}. Anyone who can label an issue could make an unattended run act on text they wrote. Keep Terminal on "ask" in Settings &gt; Security while autopilot is on. (Argv policy and the worktree sandbox still apply.)</span>
        </div>
      )}
      <div className="font-mono text-[10px] text-slate-500">
        {last ? `Last poll ${new Date(last.at * 1000).toLocaleTimeString()}: ${last.error ? last.error : `${last.found} labelled, ${last.started.length} started, ${last.known} already had a run`}` : cfg.enabled ? "Waiting for the first poll…" : "Off. Issues that already have a run are never started again by the poller."}
      </div>
      <div className="flex flex-wrap items-center gap-3 border-t pt-3">
        <Database className="h-4 w-4 text-cyan-300" />
        <div className="min-w-0 flex-1 text-[11px] text-slate-400">Issue memory: open issues are indexed for the agent's <code className="font-mono text-cyan-300">search_issues</code> (full-text, ranked by relevance, recency, entities and pins; no embeddings).{sync && <span className="text-slate-300"> Last sync: {sync.fetched} fetched, {sync.unchanged} unchanged, {sync.removed} removed, {sync.indexedTotal} indexed{sync.deferred ? `, ${sync.deferred} deferred` : ""}.</span>}</div>
        <button disabled={!!busy} onClick={() => void run("sync", async () => { const r = await ipc.issuesSync(cfg.instance ?? undefined); setSync(r); return r; }, (r: SyncReport) => `Issue memory: ${r.indexedTotal} indexed`)} className="flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-[11px] font-semibold text-slate-300 hover:bg-white/5 disabled:opacity-50"><RefreshCw className={`h-3 w-3 ${busy === "sync" ? "animate-spin" : ""}`} /> Sync issues</button>
      </div>
    </div>
  );
}
