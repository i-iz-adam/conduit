import { useEffect, useMemo, useState } from "react";
import { Database, FileText, Pin, PinOff, Search, X } from "lucide-react";
import { useIndexer } from "../stores/indexer";
import type { IndexHit } from "../lib/ipc";

const fmtBytes = (n: number) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`);
const ago = (secs: number) => {
  const d = Math.max(0, Date.now() / 1000 - secs);
  return d < 60 ? "just now" : d < 3600 ? `${Math.floor(d / 60)} min ago` : d < 86400 ? `${Math.floor(d / 3600)} h ago` : `${Math.floor(d / 86400)} d ago`;
};

const STACK_LABEL: Record<string, string> = { rust: "Rust", node: "Node", typescript: "TypeScript", python: "Python", go: "Go" };
const TAG_LABEL: Record<string, string> = { tauri: "Tauri v2", react: "React", vite: "Vite", tailwind: "Tailwind", tokio: "Tokio", sqlite: "SQLite" };

function WatcherPill({ state, message }: { state: string; message: string }) {
  const tone = state === "watching" ? "text-emerald-300 border-emerald-500/30 bg-emerald-500/10" : state === "rescanning" ? "text-cyan-300 border-cyan-500/30 bg-cyan-500/10" : state === "error" ? "text-rose-300 border-rose-500/30 bg-rose-500/10" : "text-slate-400 border-slate-600/40 bg-slate-500/10";
  return <span title={message} className={`rounded-md border px-1.5 py-0.5 font-mono text-[10px] ${tone}`}>watcher: {state}</span>;
}

function Stat({ k, v }: { k: string; v: string }) {
  return (
    <div className="rounded-lg border bg-[#15181E] px-3 py-2">
      <div className="font-mono text-[10px] uppercase tracking-wider text-slate-500">{k}</div>
      <div className="mt-0.5 font-mono text-sm text-white">{v}</div>
    </div>
  );
}

function HitCard({ hit, onPin }: { hit: IndexHit; onPin: () => void }) {
  const loc = hit.kind === "path" ? hit.path : `${hit.path}:${hit.startLine}-${hit.endLine}`;
  return (
    <div className="rounded-xl border bg-[#15181E] p-3 shadow-lg shadow-black/30">
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2">
          <FileText className="h-3.5 w-3.5 shrink-0 text-cyan-400" />
          <span className="truncate font-mono text-[11px] text-slate-200" title={loc}>{loc}</span>
          {hit.symbol && <span className="truncate rounded-md border border-indigo-500/30 bg-indigo-500/10 px-1.5 py-0.5 font-mono text-[10px] text-indigo-300">{hit.symbol}</span>}
          <span className="font-mono text-[10px] text-slate-500">{hit.language}</span>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <span className="font-mono text-[10px] text-slate-500">score {hit.score.toFixed(2)}</span>
          <button onClick={onPin} title={hit.pinned ? "Unpin" : "Pin (ranks higher)"} className={`rounded-md border p-1 ${hit.pinned ? "border-amber-500/40 bg-amber-500/10 text-amber-300" : "text-slate-400 hover:text-white"}`}>
            {hit.pinned ? <PinOff className="h-3 w-3" /> : <Pin className="h-3 w-3" />}
          </button>
        </div>
      </div>
      {hit.snippet.length > 0 && (
        <pre className="mt-2 overflow-x-auto rounded-lg bg-[#0D0F12] p-2 font-mono text-[11px] leading-5 text-slate-400">
          {hit.snippet.map((l) => (
            <div key={l.no} className={l.hit ? "text-slate-200" : ""}>
              <span className="mr-3 inline-block w-8 select-none text-right text-slate-600">{l.no}</span>
              {l.segments.map((s, i) => (s.hit ? <mark key={i} className="rounded bg-cyan-500/25 px-0.5 text-cyan-200">{s.text}</mark> : <span key={i}>{s.text}</span>))}
            </div>
          ))}
        </pre>
      )}
    </div>
  );
}

export function MemoryView() {
  const { view, scope, query, result, searching, error, progress, init, setScope, search, togglePin, saveIgnores, cancel } = useIndexer();
  const [draft, setDraft] = useState("");
  const [ignoreDraft, setIgnoreDraft] = useState("");
  useEffect(() => { void init(); }, [init]);
  useEffect(() => {
    const t = setTimeout(() => { if (draft !== query) void search(draft); }, 180);
    return () => clearTimeout(t);
  }, [draft, query, search]);

  const st = view?.status;
  const chips = useMemo(() => (st ? [...st.stack.stacks.map((s) => STACK_LABEL[s] ?? s), ...st.stack.tags.map((t) => TAG_LABEL[t] ?? t)] : []), [st]);
  if (!st) {
    return <div className="p-8 text-center text-xs text-slate-500">{error ?? "Open a workspace folder to index it."}</div>;
  }
  const running = !!st.job;
  const pct = progress && progress.total > 0 ? Math.min(100, Math.round((progress.done / progress.total) * 100)) : null;
  const last = st.lastRun;
  const addIgnore = () => {
    const v = ignoreDraft.trim();
    if (v && !st.ignores.exclude.includes(v)) void saveIgnores([...st.ignores.exclude, v], st.ignores.include);
    setIgnoreDraft("");
  };

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col overflow-hidden">
      <div className="shrink-0 space-y-4 border-b bg-[#0F1217] p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-xs font-semibold text-white">Detected Tech Stack:</span>
            {chips.length === 0 && <span className="text-xs text-slate-500">none detected yet</span>}
            {chips.map((c) => <span key={c} className="rounded-md border border-cyan-500/30 bg-cyan-500/10 px-2 py-0.5 font-mono text-[11px] text-cyan-300">{c}</span>)}
            {st.stack.monorepo && <span className="rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 font-mono text-[11px] text-amber-300">monorepo</span>}
          </div>
          <span className="font-mono text-[11px] text-emerald-400">SQLite FTS5 • 0 MB Embeddings{result ? ` • ${result.tookMs}ms last query` : ""}</span>
        </div>

        <div className="grid grid-cols-2 gap-2 md:grid-cols-5">
          <Stat k="Files" v={st.totals.files.toLocaleString()} />
          <Stat k="Chunks" v={st.totals.chunks.toLocaleString()} />
          <Stat k="Indexed size" v={fmtBytes(st.totals.bytes)} />
          <Stat k="Last indexed" v={last ? `${ago(last.finishedAt)} (${last.durationMs} ms)` : "never"} />
          <div className="rounded-lg border bg-[#15181E] px-3 py-2">
            <div className="font-mono text-[10px] uppercase tracking-wider text-slate-500">State</div>
            <div className="mt-1 flex flex-wrap items-center gap-1.5"><WatcherPill state={st.watcher.state} message={st.watcher.message} />{st.needsRebuild && <span className="font-mono text-[10px] text-amber-300">rebuild needed</span>}</div>
          </div>
        </div>

        {running && (
          <div className="rounded-xl border border-indigo-500/30 bg-indigo-500/10 p-3">
            <div className="flex items-center justify-between text-xs text-indigo-200">
              <span>{st.job!.mode === "rebuild" ? "Re-indexing" : "Syncing"} {progress?.phase === "scan" ? "(scanning folders)" : progress ? `${progress.done.toLocaleString()} / ${progress.total.toLocaleString()} files` : ""}</span>
              <button onClick={() => void cancel()} className="rounded-md border px-2 py-0.5 text-[11px] text-slate-300 hover:text-white">Cancel</button>
            </div>
            <div className="mt-2 h-1.5 overflow-hidden rounded bg-[#0D0F12]"><div className="h-full bg-indigo-500 transition-all" style={{ width: `${pct ?? 5}%` }} /></div>
          </div>
        )}
        {last?.message && <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 p-2 text-xs text-amber-200">{last.message}</div>}

        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-slate-500">
          <span>Languages:</span>
          {st.totals.languages.length === 0 ? <span>none</span> : st.totals.languages.slice(0, 10).map((l) => <span key={l.language} className="rounded border px-1.5 py-0.5 text-slate-300">{l.language} {l.files}</span>)}
        </div>

        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <span className="font-mono text-[10px] uppercase tracking-wider text-slate-500">Workspace Ignored Paths (gitignore syntax; click × to remove or add custom)</span>
            <form className="flex items-center gap-1.5" onSubmit={(e) => { e.preventDefault(); addIgnore(); }}>
              <input value={ignoreDraft} onChange={(e) => setIgnoreDraft(e.target.value)} placeholder="e.g. .cache/" className="w-28 rounded-md border bg-[#15181E] px-2 py-0.5 font-mono text-[11px] text-slate-200 outline-none" />
              <button type="submit" className="rounded-md border bg-[#1B1F28] px-2 py-0.5 text-[11px] text-cyan-300 hover:bg-indigo-500/20">+ Add</button>
            </form>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {st.ignores.exclude.map((p) => (
              <span key={p} className="flex items-center gap-1 rounded-md border bg-[#1B1F28] px-2 py-0.5 font-mono text-[11px] text-slate-200">{p}
                <button onClick={() => void saveIgnores(st.ignores.exclude.filter((x) => x !== p), st.ignores.include)} className="text-slate-500 hover:text-rose-300"><X className="h-3 w-3" /></button>
              </span>
            ))}
            {st.ignores.include.map((p) => (
              <span key={`i-${p}`} className="flex items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 font-mono text-[11px] text-emerald-300" title="Re-included although it is a built-in skip">+{p}
                <button onClick={() => void saveIgnores(st.ignores.exclude, st.ignores.include.filter((x) => x !== p))} className="text-emerald-500 hover:text-rose-300"><X className="h-3 w-3" /></button>
              </span>
            ))}
            {st.ignores.builtin.map((p) => <span key={p} title="Built-in skip (.gitignore, secrets, lockfiles, binaries and files over 1 MB are skipped too)" className="rounded-md border px-2 py-0.5 font-mono text-[11px] text-slate-600">{p}</span>)}
          </div>
        </div>

        <div className="flex items-center gap-3">
          <div className="relative flex-1">
            <Search className="absolute left-3.5 top-1/2 h-4 w-4 -translate-y-1/2 text-slate-500" />
            <input value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="Search code, symbols, paths and docs (3+ characters per term)... try 'quota pick', 'ToolRegistry', 'schema_v3'" className="w-full rounded-xl border bg-[#15181E] py-2 pl-10 pr-4 text-xs text-slate-100 outline-none placeholder:text-slate-500 focus:border-cyan-500/60" />
          </div>
          {view?.worktree && (
            <div className="flex rounded-lg border bg-[#15181E] p-0.5 text-[11px]">
              <button onClick={() => void setScope("main")} className={`rounded-md px-2 py-1 ${scope === "main" ? "bg-indigo-500/20 text-indigo-300" : "text-slate-400"}`}>Main tree</button>
              <button onClick={() => void setScope("worktree")} title={view.worktree} className={`max-w-[160px] truncate rounded-md px-2 py-1 ${scope === "worktree" ? "bg-indigo-500/20 text-indigo-300" : "text-slate-400"}`}>{view.worktree}</button>
            </div>
          )}
        </div>
      </div>

      <div className="flex-1 space-y-3 overflow-y-auto p-5">
        {error && <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 p-2 text-xs text-rose-200">{error}</div>}
        {result?.note && <div className="text-[11px] text-amber-300">{result.note}</div>}
        {searching && <div className="text-xs text-slate-500">Searching…</div>}
        {result && result.hits.length === 0 && !searching && <div className="text-center text-xs text-slate-500">No matches in {st.label}.</div>}
        {result?.hits.map((h) => <HitCard key={`${h.kind}-${h.chunkId}`} hit={h} onPin={() => void togglePin(h.path, h.kind === "path" ? "" : h.symbol, h.pinned)} />)}
        {!result && !searching && (
          <div className="flex flex-col items-center gap-2 pt-10 text-center text-xs text-slate-500">
            <Database className="h-6 w-6 text-slate-600" />
            Search {st.label} ({st.root}). Pinned files and symbols rank higher; results never include secrets.
          </div>
        )}
      </div>
    </div>
  );
}
