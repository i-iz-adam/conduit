import { Copy } from "lucide-react";
import type { CardBodyProps } from "../registry";
import { asText } from "../../../lib/cardData";
import { useToasts } from "../../../stores/toasts";

const arr = (v: unknown): Record<string, unknown>[] => (Array.isArray(v) ? (v as Record<string, unknown>[]) : []);
const strs = (v: unknown): string[] => (Array.isArray(v) ? v.map(asText) : []);

function CopyUrl({ url }: { url: string }) {
  const push = useToasts((s) => s.push);
  if (!url) return null;
  // Links are not followed from inside the app window (that would navigate the WebView away), so offer the URL.
  return (
    <button onClick={() => { void navigator.clipboard?.writeText(url).then(() => push("Link copied", "cyan")).catch(() => push(url, "indigo")); }} title={url} className="flex items-center gap-1 rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5">
      <Copy className="h-3 w-3" /> Copy link
    </button>
  );
}

function Pill({ children, tone = "slate" }: { children: React.ReactNode; tone?: "slate" | "emerald" | "rose" | "amber" | "cyan" }) {
  const cls = {
    slate: "border-slate-500/30 bg-slate-500/15 text-slate-300",
    emerald: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
    rose: "border-rose-500/30 bg-rose-500/15 text-rose-300",
    amber: "border-amber-500/30 bg-amber-500/15 text-amber-300",
    cyan: "border-cyan-500/30 bg-cyan-500/15 text-cyan-300",
  }[tone];
  return <span className={`rounded-full border px-1.5 py-0.5 font-mono text-[9px] ${cls}`}>{children}</span>;
}

/** `github.issue`: from `github_get_issue` or "Pin to Workbench". Text comes from GitHub, so it is shown as plain text. */
export function GithubIssueCard({ card, compact }: CardBodyProps) {
  const d = card.data;
  const labels = strs(d.labels);
  const comments = arr(d.comments);
  const push = useToasts((s) => s.push);
  if (d.error) return <pre className="select-text whitespace-pre-wrap p-3 font-mono text-[11px] text-rose-300">{asText(d.error)}</pre>;
  return (
    <div className="space-y-2 p-3">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-mono text-[11px] text-cyan-300">{asText(d.repo)}#{asText(d.number)}</span>
        <Pill tone={asText(d.state) === "open" ? "emerald" : "slate"}>{asText(d.state)}</Pill>
        {labels.map((l) => <Pill key={l} tone="cyan">{l}</Pill>)}
      </div>
      <div className="font-mono text-[10px] text-slate-500">by {asText(d.author)}{strs(d.assignees).length > 0 && <> · assigned to {strs(d.assignees).join(", ")}</>}</div>
      {!compact && <pre className="max-h-40 select-text overflow-auto whitespace-pre-wrap rounded-lg border bg-[#0B0D10] p-2 font-mono text-[11px] leading-5 text-slate-300">{asText(d.body) || "(no description)"}</pre>}
      {!compact && comments.length > 0 && (
        <div className="space-y-1">
          <div className="font-mono text-[10px] text-slate-500">{comments.length} comment{comments.length === 1 ? "" : "s"}{d.commentsTruncated ? " (more on GitHub)" : ""}</div>
          {comments.slice(0, 3).map((c, i) => <div key={i} className="select-text rounded-lg border bg-obsidian px-2 py-1.5 text-[11px] text-slate-300"><span className="font-mono text-slate-500">{asText(c.author)}:</span> {asText(c.body).slice(0, 240)}</div>)}
        </div>
      )}
      <div className="flex flex-wrap gap-1.5 pt-1">
        <button disabled title="Arrives in Slice 6: spawns a worktree, runs the agent and opens a Draft PR" className="rounded-md border border-indigo-500/20 bg-indigo-500/10 px-2 py-1 text-[10px] font-semibold text-indigo-300/50">⚡ Assign to Conduit</button>
        <CopyUrl url={asText(d.url)} />
        <button onClick={() => push("Pinned: this card is already on the Workbench and linkable to other cards", "cyan")} className="rounded-md border px-2 py-1 text-[10px] text-slate-300 hover:bg-white/5">Pin to Context</button>
      </div>
    </div>
  );
}

const CHECK_TONE: Record<string, "emerald" | "rose" | "amber" | "slate"> = { success: "emerald", failure: "rose", pending: "amber", none: "slate", unknown: "slate" };

/** `github.pr`: branches, CI state, files, reviews. Diff hunks and the review actions arrive with the Slice 6 PR Card. */
export function GithubPrCard({ card, compact }: CardBodyProps) {
  const d = card.data;
  const checks = (d.checks ?? {}) as { state?: string; runs?: Record<string, unknown>[] };
  const files = arr(d.files);
  const reviews = arr(d.reviews);
  const rc = arr(d.reviewComments);
  if (d.error) return <pre className="select-text whitespace-pre-wrap p-3 font-mono text-[11px] text-rose-300">{asText(d.error)}</pre>;
  const state = d.merged ? "merged" : d.draft ? "draft" : asText(d.state);
  return (
    <div className="space-y-2 p-3">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-mono text-[11px] text-cyan-300">{asText(d.repo)}#{asText(d.number)}</span>
        <Pill tone={state === "open" ? "emerald" : state === "merged" ? "cyan" : "slate"}>{state}</Pill>
        <Pill tone={CHECK_TONE[checks.state ?? "none"] ?? "slate"}>CI {checks.state ?? "none"}</Pill>
        {d.mergeable === false && <Pill tone="rose">conflicts</Pill>}
      </div>
      <div className="font-mono text-[11px] text-slate-400"><span className="text-slate-200">{asText(d.headRef)}</span> → {asText(d.baseRef)} · <span className="text-emerald-300">+{asText(d.additions)}</span> <span className="text-rose-300">-{asText(d.deletions)}</span> in {asText(d.changedFiles)} files</div>
      {!compact && (
        <>
          {(checks.runs ?? []).length > 0 && (
            <div className="space-y-0.5">
              {(checks.runs ?? []).slice(0, 6).map((r, i) => (
                <div key={i} className="flex items-center gap-2 font-mono text-[10px] text-slate-400">
                  <span className={r.conclusion === "success" ? "text-emerald-400" : r.conclusion ? "text-rose-400" : "text-amber-400"}>●</span>
                  <span className="truncate">{asText(r.name)}</span><span className="ml-auto text-slate-600">{asText(r.conclusion ?? r.status)}</span>
                </div>
              ))}
            </div>
          )}
          <div className="max-h-28 select-text overflow-auto rounded-lg border bg-[#0B0D10] p-2 font-mono text-[10px] text-slate-400">
            {files.map((f) => <div key={asText(f.filename)} className="flex gap-2"><span className="truncate">{asText(f.filename)}</span><span className="ml-auto shrink-0"><span className="text-emerald-300">+{asText(f.additions)}</span> <span className="text-rose-300">-{asText(f.deletions)}</span></span></div>)}
            {d.filesTruncated ? <div className="text-amber-300/80">more files on GitHub</div> : null}
          </div>
          {(reviews.length > 0 || rc.length > 0) && <div className="font-mono text-[10px] text-slate-500">{reviews.map((r) => `${asText(r.author)}: ${asText(r.state).toLowerCase()}`).join(" · ")}{rc.length > 0 && ` · ${rc.length} inline comment${rc.length === 1 ? "" : "s"}`}</div>}
        </>
      )}
      <div className="flex flex-wrap gap-1.5 pt-1">
        <CopyUrl url={asText(d.url)} />
        <span className="rounded-md border border-dashed px-2 py-1 text-[10px] text-slate-500">Approve / Request changes / Squash &amp; Merge: Slice 6</span>
      </div>
    </div>
  );
}
