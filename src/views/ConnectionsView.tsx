import { useEffect, useMemo, useState } from "react";
import { ArrowLeft } from "lucide-react";
import { useApp } from "../stores/app";
import { useConnectors } from "../stores/connectors";
import { AddGithubModal } from "../components/connections/AddGithubModal";
import { InstanceRow } from "../components/connections/InstanceRow";
import { IssueBrowser } from "../components/connections/IssueBrowser";
import { AutopilotPanel } from "../components/connections/AutopilotPanel";
import { RepoField } from "../components/connections/RepoField";
import { styleOf } from "../components/connections/colors";

interface CatalogEntry { id: string; name: string; category: string; auth: string; desc: string; icon: string; available: boolean; arrives: string }

// Same catalog as the prototype. Only GitHub is real in Slice 5; the rest say which self-dev issue builds them.
const CATALOG: CatalogEntry[] = [
  { id: "gmail", name: "Gmail", category: "Communication", auth: "OAuth 2.0 PKCE", desc: "Read threads, watch urgent IMAP labels, and draft linked emails.", icon: "M", available: false, arrives: "Self-dev Issue #3" },
  { id: "discord", name: "Discord", category: "Communication", auth: "Bot Token", desc: "Monitor channels for blockers, reply inline, and run multi-bot routing.", icon: "#", available: false, arrives: "Self-dev Issue #4" },
  { id: "github", name: "GitHub", category: "Dev & Code", auth: "Personal Access Token", desc: "Read issues, review PRs and comment, per workspace repo. Worktrees and Draft PRs arrive in Slice 6.", icon: "GH", available: true, arrives: "" },
  { id: "gcal", name: "Google Calendar", category: "Productivity", auth: "OAuth 2.0 PKCE", desc: "Interactive day timelines with reactive drag-to-sync Email Drafts.", icon: "Cal", available: false, arrives: "Self-dev Issue #5" },
  { id: "mcp", name: "Custom MCP", category: "MCP", auth: "STDIO / SSE", desc: "Attach any local or remote Model Context Protocol tool server.", icon: "MCP", available: false, arrives: "after the self-dev backlog" },
];
const CATS = ["All", "Communication", "Dev & Code", "Productivity", "MCP"];

export function ConnectionsView() {
  const activeWorkspaceId = useApp((s) => s.activeWorkspaceId);
  const { instances, refresh } = useConnectors();
  const [cat, setCat] = useState("All");
  const [q, setQ] = useState("");
  const [open, setOpen] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);

  // The workspace changed: its bindings and repo are different.
  useEffect(() => { void refresh(); }, [activeWorkspaceId, refresh]);

  const filtered = useMemo(
    () => CATALOG.filter((c) => (cat === "All" || c.category === cat) && (!q || [c.name, c.desc, c.auth].some((t) => t.toLowerCase().includes(q.toLowerCase())))),
    [cat, q],
  );

  if (open) {
    const meta = CATALOG.find((c) => c.id === open)!;
    const list = instances.filter((i) => i.connectorType === meta.id);
    const enabledHere = list.filter((i) => i.bindings.some((b) => b.workspaceId === activeWorkspaceId && b.enabled));
    return (
      <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
        <section className="flex min-w-0 flex-1 flex-col overflow-hidden">
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-4 border-b bg-[#0F1217] px-6 py-4">
            <div className="space-y-1.5">
              <button onClick={() => setOpen(null)} className="inline-flex items-center gap-1.5 text-xs font-medium text-slate-400 hover:text-cyan-300"><ArrowLeft className="h-3.5 w-3.5" /> Back to Connections</button>
              <div className="flex items-center gap-3">
                <div className="flex h-9 w-9 items-center justify-center rounded-xl border bg-slatecard font-mono text-xs font-bold text-cyan-300">{meta.icon}</div>
                <div>
                  <h2 className="text-base font-semibold text-white">{meta.name} Connections</h2>
                  <p className="text-xs text-slate-400">{meta.desc} ({meta.auth})</p>
                </div>
              </div>
            </div>
            {meta.available && <button onClick={() => setAdding(true)} className="rounded-xl bg-accent px-4 py-2 text-xs font-semibold text-white shadow-lg shadow-indigo-500/20 hover:bg-indigo-400">+ Add {meta.name} Instance</button>}
          </div>
          <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-6">
            {!meta.available ? (
              <div className="rounded-2xl border bg-slatecard p-10 text-center text-xs text-slate-400">{meta.name} arrives with {meta.arrives}. The multi-instance registry it will plug into is live now.</div>
            ) : (
              <>
                {activeWorkspaceId && <RepoField workspaceId={activeWorkspaceId} />}
                {list.length === 0 && (
                  <div className="space-y-3 rounded-2xl border bg-slatecard p-10 text-center">
                    <div className="text-xs text-slate-400">No {meta.name} instances configured yet.</div>
                    <button onClick={() => setAdding(true)} className="rounded-xl bg-accent px-4 py-2 text-xs font-semibold text-white">+ Add {meta.name} Instance</button>
                  </div>
                )}
                {list.map((i) => <InstanceRow key={i.id} inst={i} workspaceId={activeWorkspaceId} />)}
                {enabledHere.length > 0 && <AutopilotPanel enabled={enabledHere} />}
                {enabledHere.length > 0 && <IssueBrowser enabled={enabledHere} />}
              </>
            )}
          </div>
        </section>
        <aside className="hidden w-[28%] min-w-[260px] max-w-[340px] shrink-0 flex-col gap-4 overflow-y-auto border-l bg-[#0F1217] p-5 lg:flex">
          <div className="text-xs font-semibold uppercase tracking-wider text-slate-300">@alias Routing &amp; Disambiguation</div>
          <p className="text-[11px] leading-relaxed text-slate-400">Tool calls use an explicit <code className="font-mono text-cyan-300">@alias</code>, else this workspace's default, else the only instance turned on here.</p>
          <div className="divide-y divide-[#232730] rounded-xl border bg-slatecard font-mono text-[11px]">
            {list.length === 0 ? <div className="p-3 text-slate-500">Add an instance to see @alias routing rules.</div> : list.map((i) => {
              const b = i.bindings.find((x) => x.workspaceId === activeWorkspaceId);
              return (
                <div key={i.id} className="flex items-center justify-between gap-2 p-2.5">
                  <span className="flex min-w-0 items-center gap-1.5 text-slate-300"><span className={`h-2 w-2 shrink-0 rounded-full ${styleOf(i.colorTag).dot}`} /><span className="truncate">{i.label}</span></span>
                  <span className="shrink-0 text-cyan-300">@{i.alias}{b?.enabled ? (b.isDefault ? " ★" : "") : " (off)"}</span>
                </div>
              );
            })}
          </div>
          <div className="space-y-1.5 rounded-xl border bg-slatecard p-3 text-[11px]">
            <div className="font-mono text-[10px] uppercase text-slate-500">Conflict Rule</div>
            <div className="text-slate-300">If two instances are on in a workspace and none is the default, the agent is told to name one with <code className="font-mono text-cyan-300">instance</code> instead of guessing.</div>
          </div>
          <div className="space-y-1.5 rounded-xl border bg-slatecard p-3 text-[11px]">
            <div className="font-mono text-[10px] uppercase text-slate-500">Isolation</div>
            <div className="text-slate-300">An instance that is off for a workspace cannot be reached from it, even by <code className="font-mono text-cyan-300">@alias</code>.</div>
          </div>
        </aside>
        {adding && <AddGithubModal hasWorkspace={!!activeWorkspaceId} onClose={() => setAdding(false)} />}
      </div>
    );
  }

  return (
    <div className="min-w-0 flex-1 overflow-y-auto p-6">
      <div className="mx-auto max-w-5xl space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-lg font-semibold text-white">Connections Hub</h1>
            <p className="mt-0.5 text-xs text-slate-400">Select any connector type to open its dedicated multi-instance management page.</p>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {CATS.map((c) => <button key={c} onClick={() => setCat(c)} className={`rounded-full border px-3 py-1 text-xs font-medium ${cat === c ? "border-indigo-500/40 bg-indigo-500/20 text-indigo-300" : "bg-slatecard text-slate-400 hover:text-white"}`}>{c}</button>)}
          </div>
        </div>
        <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search connectors: Gmail, Discord, GitHub, Calendar, MCP..." className="w-full rounded-xl border bg-slatecard px-4 py-2.5 text-xs text-slate-100 outline-none placeholder:text-slate-500 focus:border-indigo-500/60" />
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
          {filtered.map((c) => {
            const n = instances.filter((i) => i.connectorType === c.id).length;
            return (
              <button key={c.id} onClick={() => setOpen(c.id)} className="group flex flex-col justify-between gap-4 rounded-2xl border bg-slatecard p-4 text-left transition-all hover:border-indigo-500/50 hover:bg-[#181C24]">
                <div className="space-y-2.5">
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex items-center gap-2.5">
                      <span className="flex h-9 w-9 items-center justify-center rounded-xl border bg-obsidian font-mono text-xs font-bold text-cyan-300">{c.icon}</span>
                      <div>
                        <div className="text-sm font-semibold text-white group-hover:text-indigo-300">{c.name}</div>
                        <div className="font-mono text-[10px] text-slate-400">{c.auth}</div>
                      </div>
                    </div>
                    <span className={`rounded-full border px-2 py-0.5 font-mono text-[10px] ${n > 0 ? "border-emerald-500/30 bg-emerald-500/15 text-emerald-400" : "bg-white/5 text-slate-400"}`}>{c.available ? `${n} ${n === 1 ? "instance" : "instances"}` : "planned"}</span>
                  </div>
                  <p className="text-xs leading-relaxed text-slate-400">{c.desc}</p>
                </div>
                <div className="flex items-center justify-between border-t pt-2 text-[11px] font-medium text-indigo-400"><span>{c.available ? "Manage instances" : c.arrives}</span><span>→</span></div>
              </button>
            );
          })}
          {filtered.length === 0 && <div className="col-span-full py-10 text-center text-xs text-slate-500">No connectors match "{q}".</div>}
        </div>
      </div>
    </div>
  );
}
