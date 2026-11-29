import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, ChevronRight, Copy, GitMerge, MessageSquarePlus, Play, RefreshCw, Square, Wrench, X } from "lucide-react";
import type { CardBodyProps } from "../registry";
import { asText } from "../../../lib/cardData";
import { ipc, type InlineDraft, type PatchHunk, type PrFileView, type PrView } from "../../../lib/ipc";
import { ciSummary, commentable, groupDrafts, lineKey, mergeGate } from "../../../lib/prDiff";
import { useToasts } from "../../../stores/toasts";
import { usePipeline, pipelineErr } from "../../../stores/pipeline";
import { useConnectors } from "../../../stores/connectors";

const TONE: Record<string, string> = {
  slate: "border-slate-500/30 bg-slate-500/15 text-slate-300",
  emerald: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
  rose: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  amber: "border-amber-500/30 bg-amber-500/15 text-amber-300",
  cyan: "border-cyan-500/30 bg-cyan-500/15 text-cyan-300",
};
const Pill = ({ tone = "slate", children }: { tone?: keyof typeof TONE; children: React.ReactNode }) => <span className={`rounded-full border px-1.5 py-0.5 font-mono text-[9px] ${TONE[tone]}`}>{children}</span>;
const CI_TONE: Record<string, keyof typeof TONE> = { success: "emerald", failure: "rose", pending: "amber", none: "slate" };

function Hunks({ file, hunks, drafts, onAdd, existing }: { file: string; hunks: PatchHunk[]; drafts: Map<string, InlineDraft[]>; onAdd: (d: InlineDraft) => void; existing: Map<string, { author: string; body: string }[]> }) {
  const [open, setOpen] = useState<string | null>(null);
  const [text, setText] = useState("");
  return (
    <div className="overflow-x-auto bg-[#0B0D10] font-mono text-[10.5px] leading-[1.45]">
      {hunks.map((h, hi) => (
        <div key={hi}>
          <div className="bg-indigo-500/10 px-2 py-0.5 text-indigo-300/80">{h.header}</div>
          {h.lines.map((l, li) => {
            const key = l.newNo !== null ? lineKey(file, l.newNo) : "";
            const can = commentable(l);
            const bg = l.kind === "add" ? "bg-emerald-500/10 text-emerald-200" : l.kind === "del" ? "bg-rose-500/10 text-rose-200" : "text-slate-400";
            return (
              <div key={li}>
                <div className={`group flex ${bg}`}>
                  <span className="w-9 shrink-0 select-none px-1 text-right text-slate-600">{l.oldNo ?? ""}</span>
                  <span className="w-9 shrink-0 select-none px-1 text-right text-slate-600">{l.newNo ?? ""}</span>
                  <button disabled={!can} onClick={() => { setOpen(open === key ? null : key); setText(""); }} title={can ? "Comment on this line" : "Deleted lines cannot take a comment"} className={`w-4 shrink-0 text-center ${can ? "text-slate-600 opacity-0 hover:text-cyan-300 group-hover:opacity-100" : "opacity-0"}`}>+</button>
                  <span className="select-text whitespace-pre pr-3">{l.kind === "add" ? "+" : l.kind === "del" ? "-" : " "}{l.text}</span>
                </div>
                {key && (existing.get(key) ?? []).map((c, i) => <div key={`e${i}`} className="select-text border-l-2 border-cyan-400/60 bg-cyan-500/5 px-3 py-1 font-sans text-[11px] text-slate-300"><span className="font-mono text-cyan-300">{c.author}</span> {c.body}</div>)}
                {key && (drafts.get(key) ?? []).map((c, i) => <div key={`d${i}`} className="border-l-2 border-amber-400/70 bg-amber-500/5 px-3 py-1 font-sans text-[11px] text-amber-100"><span className="font-mono text-amber-300">pending</span> {c.body}</div>)}
                {key && open === key && (
                  <div className="flex gap-1.5 bg-obsidian px-2 py-1.5 font-sans">
                    <input autoFocus value={text} onChange={(e) => setText(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" && text.trim()) { onAdd({ path: file, line: l.newNo ?? 0, body: text.trim() }); setOpen(null); } }} placeholder="Inline comment, Enter to add to the review" className="min-w-0 flex-1 rounded border bg-slatecard px-2 py-1 text-[11px] text-slate-200 outline-none" />
                    <button onClick={() => { if (text.trim()) { onAdd({ path: file, line: l.newNo ?? 0, body: text.trim() }); setOpen(null); } }} className="rounded bg-accent px-2 text-[10px] font-semibold text-white">Add</button>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

function FileBlock({ f, drafts, existing, onAdd, defaultOpen }: { f: PrFileView; drafts: Map<string, InlineDraft[]>; existing: Map<string, { author: string; body: string }[]>; onAdd: (d: InlineDraft) => void; defaultOpen: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div className="overflow-hidden rounded-lg border">
      <button onClick={() => setOpen(!open)} className="flex w-full items-center gap-1.5 bg-surface px-2 py-1 text-left font-mono text-[10.5px] text-slate-200">
        {open ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
        <span className="truncate">{f.filename}</span>
        <span className="ml-auto shrink-0"><span className="text-emerald-300">+{f.additions}</span> <span className="text-rose-300">-{f.deletions}</span></span>
      </button>
      {open && (f.patchOmitted ? <div className="px-3 py-2 font-mono text-[10px] text-slate-500">No diff from GitHub (binary or too large).</div> : <Hunks file={f.filename} hunks={f.hunks} drafts={drafts} existing={existing} onAdd={onAdd} />)}
    </div>
  );
}

/**
 * `github.pr`, the full version: live data (CI polls while it is pending), diff hunks with click-to-comment, review
 * actions, Squash & Merge, Address Review Comments and Launch Preview Build. Every button that writes to GitHub opens an
 * approval card first (unless the person whitelisted GitHub writes); text from GitHub is rendered as plain text.
 */
export function GithubPrFull({ card, compact }: CardBodyProps) {
  const d = card.data;
  const number = Number(d.number ?? 0);
  const inst = useConnectors((s) => (card.instanceId ? s.instances.find((i) => i.id === card.instanceId) : undefined));
  const alias = inst?.alias;
  const push = useToasts((s) => s.push);
  const preview = usePipeline((s) => s.preview);
  const [view, setView] = useState<PrView | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [drafts, setDrafts] = useState<InlineDraft[]>([]);
  const [summary, setSummary] = useState("");
  const [busy, setBusy] = useState("");
  const alive = useRef(true);
  useEffect(() => () => { alive.current = false; }, []);

  const load = useCallback(async () => {
    if (!number) return;
    setLoading(true);
    try {
      const v = await ipc.githubPrGet(number, alias);
      if (alive.current) { setView(v); setError(""); }
    } catch (e) {
      if (alive.current) setError(pipelineErr(e));
    } finally {
      if (alive.current) setLoading(false);
    }
  }, [number, alias]);

  useEffect(() => { if (!compact) void load(); }, [compact, load]);
  // Live CI: poll every 20 s while checks run, and while a run is still working on this PR.
  const pending = view?.pr.checks.state === "pending" || view?.runActive;
  useEffect(() => {
    if (compact || !pending) return;
    const t = setInterval(() => void load(), 20_000);
    return () => clearInterval(t);
  }, [compact, pending, load]);

  const existing = useMemo(() => {
    const m = new Map<string, { author: string; body: string }[]>();
    for (const c of view?.pr.reviewComments ?? []) if (c.line) m.set(lineKey(c.path, c.line), [...(m.get(lineKey(c.path, c.line)) ?? []), { author: c.author, body: c.body }]);
    return m;
  }, [view]);
  const draftMap = useMemo(() => groupDrafts(drafts), [drafts]);

  if (d.error && !view) return <pre className="select-text whitespace-pre-wrap p-3 font-mono text-[11px] text-rose-300">{asText(d.error)}</pre>;

  // Compact: the summary the agent saw (cached in the card). Full: live.
  const pr = view?.pr;
  const checks = pr?.checks ?? ((d.checks ?? { state: "none", runs: [] }) as { state: string; runs: [] });
  const state = (pr?.merged ?? d.merged) ? "merged" : (pr?.draft ?? d.draft) ? "draft" : asText(pr?.state ?? d.state);
  const url = asText(pr?.url ?? d.url);
  const gate = pr ? mergeGate(pr) : { ok: false, why: "Loading" };
  const wtId = view?.worktreeId ?? null;
  const previewHere = preview.running && preview.worktreeId === wtId;

  const act = async (name: string, fn: () => Promise<string>, after?: () => void) => {
    setBusy(name);
    try {
      push(await fn(), "emerald");
      after?.();
      await load();
    } catch (e) {
      push(pipelineErr(e), "rose");
    } finally {
      if (alive.current) setBusy("");
    }
  };
  const ctxArgs = pr ? { title: pr.title, ci: ciSummary(pr.checks), base: pr.baseRef, diffstat: `+${pr.additions} -${pr.deletions} in ${pr.changedFiles} files` } : {};
  const review = (event: "approve" | "request_changes" | "comment") => act(`review:${event}`, () => ipc.githubPrReview({ number, event, body: summary, comments: drafts, commit_sha: pr?.headSha, instance: alias, context: ctxArgs }), () => { setDrafts([]); setSummary(""); });

  return (
    <div className="space-y-2 p-3">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-mono text-[11px] text-cyan-300">{asText(view?.repo ?? d.repo)}#{number}</span>
        <Pill tone={state === "open" ? "emerald" : state === "merged" ? "cyan" : "slate"}>{state}</Pill>
        <Pill tone={CI_TONE[checks.state] ?? "slate"}>CI {checks.state}</Pill>
        {(pr?.mergeable ?? d.mergeable) === false && <Pill tone="rose">conflicts</Pill>}
        {view?.run && <Pill tone="cyan">{view.run.phase === "done" ? "opened by Conduit" : `run: ${view.run.phase}`}</Pill>}
        {!compact && <button onClick={() => void load()} title="Reload" className="ml-auto rounded p-1 text-slate-400 hover:bg-white/5"><RefreshCw className={`h-3 w-3 ${loading ? "animate-spin" : ""}`} /></button>}
      </div>
      <div className="select-text text-xs font-semibold text-slate-100">{asText(pr?.title ?? d.title)}</div>
      <div className="font-mono text-[11px] text-slate-400"><span className="text-slate-200">{asText(pr?.headRef ?? d.headRef)}</span> → {asText(pr?.baseRef ?? d.baseRef)} · <span className="text-emerald-300">+{asText(pr?.additions ?? d.additions)}</span> <span className="text-rose-300">-{asText(pr?.deletions ?? d.deletions)}</span> in {asText(pr?.changedFiles ?? d.changedFiles)} files</div>
      {error && <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-2 py-1.5 text-[11px] text-rose-300">{error}</div>}

      {!compact && pr && (
        <>
          {checks.runs.length > 0 && (
            <div className="space-y-0.5">
              {checks.runs.slice(0, 8).map((r, i) => (
                <div key={i} className="flex items-center gap-2 font-mono text-[10px] text-slate-400">
                  <span className={r.conclusion === "success" ? "text-emerald-400" : r.conclusion ? "text-rose-400" : "animate-pulse text-amber-400"}>●</span>
                  <span className="truncate">{r.name}</span><span className="ml-auto text-slate-600">{r.conclusion ?? r.status}</span>
                </div>
              ))}
            </div>
          )}
          {pr.reviews.length > 0 && <div className="font-mono text-[10px] text-slate-500">{pr.reviews.map((r) => `${r.author}: ${r.state.toLowerCase()}`).join(" · ")}{pr.reviewComments.length > 0 && ` · ${pr.reviewComments.length} inline comment${pr.reviewComments.length === 1 ? "" : "s"}`}</div>}
          <div className="max-h-[420px] space-y-1.5 overflow-y-auto pr-0.5">
            {view!.files.map((f, i) => <FileBlock key={f.filename} f={f} defaultOpen={i < 2} drafts={draftMap} existing={existing} onAdd={(x) => setDrafts((s) => [...s, x])} />)}
            {pr.filesTruncated && <div className="font-mono text-[10px] text-amber-300/80">More files on GitHub (the list is capped).</div>}
          </div>

          {state !== "merged" && state !== "closed" && (
            <div className="space-y-1.5 rounded-lg border bg-obsidian p-2">
              <textarea value={summary} onChange={(e) => setSummary(e.target.value)} rows={2} placeholder={drafts.length ? `Review summary (${drafts.length} inline comment${drafts.length === 1 ? "" : "s"} pending)` : "Review summary (needed to request changes without inline comments)"} className="w-full resize-none rounded border bg-slatecard px-2 py-1 text-[11px] text-slate-200 outline-none" />
              {drafts.length > 0 && <button onClick={() => setDrafts([])} className="flex items-center gap-1 font-mono text-[10px] text-slate-500 hover:text-slate-300"><X className="h-3 w-3" /> discard {drafts.length} pending comment{drafts.length === 1 ? "" : "s"}</button>}
              <div className="flex flex-wrap gap-1.5">
                <button disabled={!!busy} onClick={() => void review("approve")} className="flex items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-1 text-[10px] font-semibold text-emerald-300 hover:bg-emerald-500/20 disabled:opacity-50"><Check className="h-3 w-3" /> Approve</button>
                <button disabled={!!busy || (!summary.trim() && drafts.length === 0)} onClick={() => void review("request_changes")} className="flex items-center gap-1 rounded-md border border-rose-500/30 bg-rose-500/10 px-2 py-1 text-[10px] font-semibold text-rose-300 hover:bg-rose-500/20 disabled:opacity-40"><MessageSquarePlus className="h-3 w-3" /> Request changes</button>
                <button disabled={!!busy || (!summary.trim() && drafts.length === 0)} onClick={() => void review("comment")} className="rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5 disabled:opacity-40">Comment only</button>
                {pr.draft && <button disabled={!!busy} onClick={() => void act("ready", () => ipc.githubPrReady({ number, instance: alias }))} className="rounded-md border border-cyan-500/30 bg-cyan-500/10 px-2 py-1 text-[10px] font-semibold text-cyan-300 hover:bg-cyan-500/20 disabled:opacity-50">Ready for review</button>}
                <button disabled={!!busy || !gate.ok} title={gate.why || "Squash and merge, only if the head is still the commit you see"} onClick={() => void act("merge", () => ipc.githubPrMerge({ number, method: "squash", expected_head_sha: pr.headSha, instance: alias, context: ctxArgs }))} className="ml-auto flex items-center gap-1 rounded-md bg-accent px-2.5 py-1 text-[10px] font-semibold text-white hover:bg-indigo-400 disabled:opacity-40"><GitMerge className="h-3 w-3" /> Squash &amp; Merge</button>
              </div>
              {!gate.ok && <div className="font-mono text-[10px] text-slate-500">Merge: {gate.why}</div>}
              {busy && <div className="font-mono text-[10px] text-amber-300">Waiting for your approval card or for GitHub…</div>}
            </div>
          )}

          <div className="flex flex-wrap gap-1.5 border-t pt-2">
            <button disabled={!!busy || view!.runActive || !wtId || state === "merged"} title={wtId ? "Reopens the same worktree, fixes the review comments, verifies and pushes" : "No worktree from a Conduit run belongs to this PR"} onClick={() => void act("address", async () => { await ipc.pipelineAddressReview(number, alias); void usePipeline.getState().refresh(); return "Addressing review comments in the same worktree"; })} className="flex items-center gap-1 rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-1 text-[10px] font-semibold text-indigo-300 hover:bg-indigo-500/20 disabled:opacity-40"><Wrench className="h-3 w-3" /> Address Review Comments</button>
            {previewHere ? (
              <button onClick={() => void act("preview", async () => { await ipc.previewStop(); return "Preview stopped"; })} className="flex items-center gap-1 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[10px] font-semibold text-amber-300"><Square className="h-3 w-3" /> Stop preview ({preview.stage})</button>
            ) : (
              <button disabled={!!busy || !wtId} title="Runs pnpm tauri dev with CONDUIT_PROFILE=dev in this PR's worktree (separate data and keyring). The first build takes minutes." onClick={() => void act("preview", async () => { await ipc.previewStart(wtId!); void usePipeline.getState().refresh(); return "Preview build starting. Output streams to the Director terminal."; })} className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5 disabled:opacity-40"><Play className="h-3 w-3" /> Launch Preview Build</button>
            )}
            {url && <button onClick={() => void navigator.clipboard?.writeText(url).then(() => push("Link copied", "cyan"))} title={url} className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5"><Copy className="h-3 w-3" /> Copy link</button>}
          </div>
        </>
      )}
      {compact && url && <div className="truncate font-mono text-[10px] text-slate-600">{url}</div>}
    </div>
  );
}
