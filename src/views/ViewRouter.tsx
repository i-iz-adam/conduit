import { useActiveWorkspace, useApp } from "../stores/app";
import { VIEW_BY_ID, type ViewId } from "./registry";
import { SettingsView } from "./SettingsView";
import { WorkbenchView } from "./WorkbenchView";
import { DirectorView } from "./DirectorView";
import { MemoryView } from "./MemoryView";
import { ConnectionsView } from "./ConnectionsView";

function Row({ k, v, ok }: { k: string; v: string; ok?: boolean }) {
  return (
    <div className="flex items-center justify-between gap-6 border-b py-1.5 last:border-b-0">
      <span className="text-slate-400">{k}</span>
      <span className={`truncate font-mono text-[11px] ${ok === undefined ? "text-slate-200" : ok ? "text-emerald-300" : "text-rose-300"}`}>
        {v}
      </span>
    </div>
  );
}

function SystemCard() {
  const info = useApp((s) => s.info);
  const ws = useActiveWorkspace();
  if (!info) return null;
  return (
    <div className="w-[460px] max-w-full rounded-xl border bg-slatecard p-4 text-xs shadow-xl shadow-black/40">
      <div className="mb-2 font-mono text-[10px] uppercase tracking-wider text-slate-500">System check</div>
      <Row k="Conduit" v={`v${info.version}`} />
      <Row k="Profile" v={info.profile} />
      <Row k="SQLite" v={info.db.sqliteVersion} />
      <Row k="FTS5 (porter unicode61)" v={info.db.fts5 ? "available" : "MISSING"} ok={info.db.fts5} />
      <Row k="Trigram (code_fts)" v={info.db.trigram ? "available" : "MISSING"} ok={info.db.trigram} />
      <Row k="Journal mode" v={info.db.journalMode} ok={info.db.journalMode === "wal"} />
      <Row k="Schema version" v={String(info.db.schemaVersion)} />
      <Row k="Data dir" v={info.dataDir} />
      <Row k="Active workspace" v={ws ? ws.rootPath : "none, use the switcher to open a folder"} />
    </div>
  );
}

function Placeholder({ id }: { id: ViewId }) {
  const view = VIEW_BY_ID[id];
  const Icon = view.icon;
  return (
    <div className="flex h-full min-h-[300px] flex-col items-center justify-center gap-5 p-8">
      <div className="flex flex-col items-center gap-2 text-center">
        <div className="flex h-11 w-11 items-center justify-center rounded-xl border border-indigo-500/30 bg-indigo-500/15 text-indigo-400">
          <Icon className="h-5 w-5" />
        </div>
        <h1 className="text-sm font-semibold text-white">{view.title}</h1>
        <p className="font-mono text-[11px] text-slate-500">Arrives in {view.arrivesIn}</p>
      </div>
      {id === "workbench" && <SystemCard />}
    </div>
  );
}

export function ViewRouter() {
  const active = useApp((s) => s.activeView);
  if (active === "settings") return <main className="flex min-w-0 flex-1 overflow-hidden bg-obsidian"><SettingsView /></main>;
  if (active === "workbench") {
    return <main className="flex min-w-0 flex-1 overflow-hidden bg-obsidian"><WorkbenchView empty={<SystemCard />} /></main>;
  }
  if (active === "connections") return <main className="flex min-w-0 flex-1 overflow-hidden bg-obsidian"><ConnectionsView /></main>;
  if (active === "memory") return <main className="flex min-w-0 flex-1 overflow-hidden bg-obsidian"><MemoryView /></main>;
  if (active === "director") return <main className="flex min-w-0 flex-1 overflow-hidden bg-obsidian"><DirectorView /></main>;
  return <main className="min-w-0 flex-1 overflow-auto bg-obsidian"><Placeholder id={active} /></main>;
}
