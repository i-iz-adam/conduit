import { useCallback, useEffect, useMemo, useState } from "react";
import { ipc, type CatalogEntry, type CatalogView } from "../../lib/ipc";
import { fmtDuration } from "../../lib/format";
import { Modal } from "../ui/Modal";
import { useRouter } from "../../stores/router";
import { useToasts } from "../../stores/toasts";

/** What picking a model does. `browse` shows every action on every row (used from a provider's own section). */
export type BrowserMode = "pin" | "fallback" | "browse";

const SHOW_LIMIT = 150;

const fmtCtx = (n: number) => (n >= 1_000_000 ? `${+(n / 1_000_000).toFixed(1)}M` : n >= 1000 ? `${Math.round(n / 1000)}k` : String(n));

function Flag({ on, label, title }: { on: boolean | null; label: string; title: string }) {
  if (on === null) return null;
  return (
    <span title={title} className={`rounded border px-1 font-mono text-[9px] ${on ? "border-emerald-500/30 text-emerald-300" : "border-white/10 text-slate-600 line-through"}`}>{label}</span>
  );
}

export function ModelBrowser({ mode, accountId, onClose }: { mode: BrowserMode; accountId?: string; onClose: () => void }) {
  const state = useRouter((s) => s.state);
  const tick = useRouter((s) => s.catalogTick);
  const { setPin, setFallbackModel } = useRouter();
  const push = useToasts((s) => s.push);
  const accounts = useMemo(() => (state?.providers ?? []).map((p) => p.account).filter((a) => a.enabled && (!accountId || a.id === accountId)), [state, accountId]);
  const [sel, setSel] = useState<string | null>(accountId ?? null);
  const [view, setView] = useState<CatalogView | null>(null);
  const [loading, setLoading] = useState(false);
  const [q, setQ] = useState("");
  const [chatOnly, setChatOnly] = useState(true);
  const [freeOnly, setFreeOnly] = useState(false);
  const [typed, setTyped] = useState("");

  const active = sel ?? accounts.find((a) => a.hasKey || !a.needsKey)?.id ?? accounts[0]?.id ?? null;
  const account = accounts.find((a) => a.id === active);

  const load = useCallback(async (id: string, refreshIfStale: boolean) => {
    try {
      let v = await ipc.routerCatalog(id);
      setView(v);
      if (refreshIfStale && (v.stale || v.total === 0)) {
        setLoading(true);
        await ipc.providerRefreshModels(id, false);
        v = await ipc.routerCatalog(id);
        setView(v);
      }
    } catch (e) {
      push(String(e), "rose");
    }
    setLoading(false);
  }, [push]);

  useEffect(() => { if (active) { setView(null); void load(active, true); } }, [active, load]);
  // A refresh finishing elsewhere (key saved, Test pressed) reloads the open list.
  useEffect(() => { if (active && tick > 0) void load(active, false); }, [tick, active, load]);

  const rows = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return (view?.models ?? []).filter((m) => (!chatOnly || m.chat) && (!freeOnly || m.free === true) && (!needle || m.modelId.toLowerCase().includes(needle) || m.displayName.toLowerCase().includes(needle)));
  }, [view, q, chatOnly, freeOnly]);
  const anyFree = (view?.models ?? []).some((m) => m.free !== null);

  const choose = async (modelId: string) => {
    if (!active) return;
    if (mode === "pin") { await setPin(active, modelId); onClose(); }
    else if (mode === "fallback") { await setFallbackModel(active, modelId); onClose(); }
  };
  const toggleAuto = async (m: CatalogEntry) => {
    try { await ipc.modelSetInAuto(active!, m.modelId, !m.inAuto); await load(active!, false); await useRouter.getState().refresh(); } catch (e) { push(String(e), "rose"); }
  };
  const addTyped = async () => {
    const id = typed.trim();
    if (!id || !active) return;
    if (mode === "browse") {
      try { await ipc.modelSetInAuto(active, id, true); setTyped(""); await load(active, false); await useRouter.getState().refresh(); push(`${id} added to Auto`, "emerald"); } catch (e) { push(String(e), "rose"); }
    } else await choose(id);
  };
  const refreshNow = async () => {
    if (!active) return;
    setLoading(true);
    const r = await ipc.providerRefreshModels(active, true).catch((e) => ({ ok: false, error: String(e), count: 0 }));
    push(r.ok ? `${account?.label}: ${r.count} models` : `${account?.label}: ${r.error}`, r.ok ? "emerald" : "rose");
    await load(active, false);
  };

  const title = mode === "pin" ? "Choose a model for chat" : mode === "fallback" ? "Choose the fallback model" : `${account?.label ?? "Provider"} models`;
  const age = view && view.fetchedAt > 0 ? fmtDuration(Math.max(0, Math.floor(Date.now() / 1000) - view.fetchedAt)) : null;

  return (
    <Modal title={title} onClose={onClose} xl>
      <div className="flex h-[70vh] min-h-0 text-xs">
        {!accountId && (
          <div className="w-44 shrink-0 space-y-0.5 overflow-y-auto border-r bg-obsidian/60 p-2">
            {accounts.map((a) => (
              <button key={a.id} onClick={() => setSel(a.id)} className={`flex w-full items-center justify-between gap-1 rounded-lg px-2 py-1.5 text-left ${a.id === active ? "bg-indigo-500/20 text-indigo-200" : "text-slate-300 hover:bg-surface"}`}>
                <span className="truncate">{a.label}</span>
                {a.needsKey && !a.hasKey && <span className="shrink-0 font-mono text-[8px] text-amber-300">NO KEY</span>}
              </button>
            ))}
            {accounts.length === 0 && <div className="p-2 text-[11px] text-slate-500">No enabled providers. Add one in Settings.</div>}
          </div>
        )}
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="space-y-2 border-b p-3">
            <div className="flex items-center gap-2">
              <input autoFocus value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search models…" className="min-w-0 flex-1 rounded-lg border bg-obsidian px-2.5 py-1.5 text-slate-100 outline-none focus:border-indigo-500/60" />
              <button onClick={() => void refreshNow()} disabled={loading || !active} className="shrink-0 rounded-lg border bg-slatecard px-2.5 py-1.5 font-semibold text-cyan-300 hover:bg-surface disabled:opacity-60">{loading ? "Fetching…" : "Refresh"}</button>
            </div>
            <div className="flex flex-wrap items-center gap-3 font-mono text-[10px] text-slate-400">
              <label className="flex items-center gap-1"><input type="checkbox" checked={chatOnly} onChange={(e) => setChatOnly(e.target.checked)} /> chat models only</label>
              {anyFree && <label className="flex items-center gap-1"><input type="checkbox" checked={freeOnly} onChange={(e) => setFreeOnly(e.target.checked)} /> free only</label>}
              <span className="ml-auto text-slate-500">{view ? `${rows.length} of ${view.total}` : ""}{age ? ` · updated ${age} ago` : ""}</span>
            </div>
            {view?.error && <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-200">Last refresh failed: {view.error}{view.total > 0 ? " (showing the cached list)" : ""}</div>}
          </div>

          <div className="min-h-0 flex-1 space-y-1 overflow-y-auto p-3">
            {account && account.needsKey && !account.hasKey && view?.total === 0 && <div className="rounded-xl border border-dashed p-3 text-slate-500">Save this provider&apos;s API key first; its model list is fetched live.</div>}
            {view && view.total === 0 && !view.error && !loading && !(account?.needsKey && !account.hasKey) && <div className="rounded-xl border border-dashed p-3 text-slate-500">The provider listed no models. You can still add one by id below.</div>}
            {rows.slice(0, SHOW_LIMIT).map((m) => (
              <div key={m.modelId} className={`flex items-center gap-2 rounded-xl border bg-slatecard px-3 py-2 ${m.pinned || m.fallback ? "border-indigo-500/50" : ""}`}>
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate font-semibold text-slate-100">{m.displayName}</span>
                    {m.pinned && <span className="rounded bg-indigo-500/20 px-1 font-mono text-[9px] text-indigo-300">IN USE</span>}
                    {m.fallback && <span className="rounded bg-amber-500/20 px-1 font-mono text-[9px] text-amber-300">FALLBACK</span>}
                    {m.inAuto && <span className="rounded bg-cyan-500/15 px-1 font-mono text-[9px] text-cyan-300">AUTO</span>}
                    {m.free === true && <span className="rounded bg-emerald-500/15 px-1 font-mono text-[9px] text-emerald-300">FREE</span>}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="truncate font-mono text-[10px] text-cyan-300/80" title={m.modelId}>{m.modelId}</span>
                    {m.context > 0 && <span className="font-mono text-[9px] text-slate-500">{fmtCtx(m.context)} ctx</span>}
                    <Flag on={m.tools} label="tools" title="Supports tool calls" />
                    <Flag on={m.vision} label="vision" title="Accepts images" />
                    {!m.chat && <span className="rounded border border-white/10 px-1 font-mono text-[9px] text-slate-500" title="Not a text chat model">non-chat</span>}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-1.5 text-[10px]">
                  {mode === "browse" ? (
                    <>
                      <button onClick={() => void setPin(active!, m.modelId)} className="rounded-lg bg-indigo-500/20 px-2 py-1 font-semibold text-indigo-300 hover:bg-indigo-500 hover:text-white">Use</button>
                      <button onClick={() => void toggleAuto(m)} className="rounded-lg border px-2 py-1 text-slate-300 hover:bg-surface">{m.inAuto ? "Remove from Auto" : "Add to Auto"}</button>
                      <button onClick={() => void setFallbackModel(active!, m.modelId)} className="rounded-lg border px-2 py-1 text-slate-300 hover:bg-surface" title="Use when every Auto option has failed">Fallback</button>
                    </>
                  ) : (
                    <button onClick={() => void choose(m.modelId)} className="rounded-lg bg-indigo-500/20 px-3 py-1 font-semibold text-indigo-300 hover:bg-indigo-500 hover:text-white">{mode === "pin" ? "Use this model" : "Set as fallback"}</button>
                  )}
                </div>
              </div>
            ))}
            {rows.length > SHOW_LIMIT && <div className="p-2 text-center font-mono text-[10px] text-slate-500">Showing the first {SHOW_LIMIT}. Type in the search box to narrow the list.</div>}
            {view && view.total > 0 && rows.length === 0 && <div className="p-3 text-slate-500">Nothing matches.</div>}
          </div>

          <div className="flex items-center gap-2 border-t p-3">
            <input value={typed} onChange={(e) => setTyped(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") void addTyped(); }} placeholder="Or type a model id the list does not show" className="min-w-0 flex-1 rounded-lg border bg-obsidian px-2.5 py-1.5 font-mono text-cyan-300 outline-none focus:border-indigo-500/60" />
            <button onClick={() => void addTyped()} disabled={!typed.trim() || !active} className="shrink-0 rounded-lg bg-indigo-500/20 px-3 py-1.5 font-semibold text-indigo-300 hover:bg-indigo-500 hover:text-white disabled:opacity-50">{mode === "browse" ? "Add to Auto" : mode === "pin" ? "Use" : "Set"}</button>
          </div>
        </div>
      </div>
    </Modal>
  );
}
