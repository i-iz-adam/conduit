import { useState, type FormEvent } from "react";
import { ipc, type ModelView, type ProviderView } from "../../lib/ipc";
import { TIER_LABEL } from "../../lib/format";
import { useToasts } from "../../stores/toasts";
import { useRouter } from "../../stores/router";
import { ModelCard } from "./ModelCard";
import { LimitsModal } from "./LimitsModal";
import { ModelBrowser } from "./ModelBrowser";
import { fmtDuration } from "../../lib/format";

const TIER_PILL: Record<string, string> = {
  free: "border-emerald-500/30 bg-emerald-500/10 text-emerald-300",
  local: "border-cyan-500/30 bg-cyan-500/10 text-cyan-300",
  subscription: "border-indigo-500/30 bg-indigo-500/10 text-indigo-300",
  paid: "border-amber-500/30 bg-amber-500/10 text-amber-300",
};

export function ProviderSection({ p, elapsed }: { p: ProviderView; elapsed: number }) {
  const a = p.account;
  const push = useToasts((s) => s.push);
  const refresh = useRouter((s) => s.refresh);
  const [key, setKey] = useState("");
  const [replacing, setReplacing] = useState(false);
  const [testing, setTesting] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [fetching, setFetching] = useState(false);
  const [editing, setEditing] = useState<ModelView | null>(null);
  const run = async (fn: () => Promise<unknown>, ok?: string) => {
    try {
      await fn();
      if (ok) push(ok, "emerald");
      await refresh();
    } catch (e) {
      push(String(e), "rose");
    }
  };

  const saveKey = async (e: FormEvent) => {
    e.preventDefault();
    const k = key;
    setKey(""); // clear immediately: the WebView holds the secret only while the user types it
    await run(() => ipc.providerSetKey(a.id, k), "Key sealed in OS Keyring");
    setReplacing(false);
  };

  const test = async () => {
    setTesting(true);
    try {
      const r = await ipc.providerTest(a.id);
      push(r.ok ? `${a.label}: ${r.message}` : `${a.label}: ${r.message}`, r.ok ? "emerald" : "rose");
      await refresh();
    } catch (e) {
      push(String(e), "rose");
    }
    setTesting(false);
  };

  const fetchModels = async () => {
    setFetching(true);
    try {
      const r = await ipc.providerRefreshModels(a.id, true);
      push(r.ok ? `${a.label}: ${r.count} models fetched${r.adopted ? `, ${r.adopted} added to Auto` : ""}${r.retired ? `, ${r.retired} no longer listed` : ""}` : `${a.label}: ${r.error}`, r.ok ? "emerald" : "rose");
      await refresh();
    } catch (e) {
      push(String(e), "rose");
    }
    setFetching(false);
  };
  const c = p.catalog;
  const nowSecs = Math.floor(Date.now() / 1000);

  return (
    <section className={`space-y-3 ${a.enabled ? "" : "opacity-70"}`}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2.5">
          <h3 className="text-xs font-semibold text-white">{a.label}</h3>
          <span className={`rounded-full border px-2 py-0.5 font-mono text-[9px] uppercase ${TIER_PILL[a.tier]}`}>{TIER_LABEL[a.tier]}</span>
          {a.needsKey && (
            <span className={`rounded-full px-2 py-0.5 font-mono text-[9px] ${a.hasKey ? "bg-emerald-500/15 text-emerald-300" : "bg-amber-500/15 text-amber-300"}`}>
              {a.hasKey ? "KEY SEALED" : "NO KEY"}
            </span>
          )}
        </div>
        <div className="flex items-center gap-2 text-[11px]">
          <button onClick={() => setBrowsing(true)} className="rounded-lg border bg-slatecard px-2.5 py-1 font-semibold text-indigo-300 hover:bg-surface">Models{c.count > 0 ? ` (${c.count})` : ""}</button>
          <button disabled={fetching} onClick={() => void fetchModels()} className="rounded-lg border bg-slatecard px-2.5 py-1 font-semibold text-slate-300 hover:bg-surface disabled:opacity-60" title="Fetch this provider's live model list">{fetching ? "Fetching…" : "Refresh models"}</button>
          <button disabled={testing} onClick={() => void test()} className="rounded-lg border bg-slatecard px-2.5 py-1 font-semibold text-cyan-300 hover:bg-surface disabled:opacity-60">{testing ? "Testing…" : "Test"}</button>
          <button onClick={() => void run(() => ipc.providerSetEnabled(a.id, !a.enabled))} className="rounded-lg border bg-slatecard px-2.5 py-1 font-semibold text-slate-300 hover:bg-surface">{a.enabled ? "Disable" : "Enable"}</button>
          <button
            onClick={() => { if (window.confirm(`Delete ${a.label} and its stored key?`)) void run(() => ipc.providerDelete(a.id), `${a.label} removed`); }}
            className="rounded-lg border bg-slatecard px-2.5 py-1 font-semibold text-rose-300 hover:bg-surface"
          >Delete</button>
        </div>
      </div>

      {a.notes && <p className={`text-[11px] leading-relaxed ${a.notes.startsWith("DISABLED") ? "text-amber-300/80" : "text-slate-500"}`}>{a.notes}</p>}
      {a.baseUrl && <div className="font-mono text-[10px] text-slate-600">{a.baseUrl}</div>}
      <div className={`font-mono text-[10px] ${c.error ? "text-amber-300/80" : "text-slate-600"}`}>
        {c.error
          ? `Model list: ${c.error}`
          : c.fetchedAt > 0
            ? `${c.count} models cached · fetched ${fmtDuration(Math.max(0, nowSecs - c.fetchedAt))} ago`
            : a.needsKey && !a.hasKey ? "Model list is fetched live once a key is saved." : "Model list not fetched yet."}
      </div>

      {a.needsKey && (!a.hasKey || replacing) && (
        <form onSubmit={(e) => void saveKey(e)} className="flex items-center gap-2">
          <input
            type="password"
            autoComplete="off"
            spellCheck={false}
            value={key}
            onChange={(e) => setKey(e.target.value)}
            placeholder={`${a.label} API key`}
            className="flex-1 rounded-lg border bg-obsidian px-2.5 py-1.5 font-mono text-xs text-slate-100 outline-none focus:border-indigo-500/60"
          />
          <button type="submit" disabled={!key.trim()} className="rounded-lg bg-indigo-500/20 px-3 py-1.5 text-xs font-semibold text-indigo-300 hover:bg-indigo-500 hover:text-white disabled:opacity-50">Seal key</button>
          {replacing && <button type="button" onClick={() => { setKey(""); setReplacing(false); }} className="text-xs text-slate-400 hover:text-white">Cancel</button>}
        </form>
      )}
      {a.needsKey && a.hasKey && !replacing && (
        <div className="flex gap-3 text-[10px]">
          <button onClick={() => setReplacing(true)} className="text-slate-500 hover:text-white">Replace key</button>
          <button onClick={() => void run(() => ipc.providerClearKey(a.id), "Key removed")} className="text-slate-500 hover:text-rose-300">Remove key</button>
        </div>
      )}

      <div className="grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
        {p.models.map((m) => (
          <ModelCard
            key={m.id}
            m={m}
            priority={m.priority}
            elapsed={elapsed}
            onEdit={() => setEditing(m)}
            onToggle={() => void run(() => ipc.modelSetEnabled(m.id, !m.enabled))}
          />
        ))}
        {p.models.length === 0 && <div className="rounded-2xl border border-dashed p-4 text-[11px] text-slate-500">No models in Auto yet. They appear after the first live fetch, or add some with “Models”.</div>}
      </div>
      {browsing && <ModelBrowser mode="browse" accountId={a.id} onClose={() => setBrowsing(false)} />}
      {editing && <LimitsModal model={editing} onClose={() => setEditing(null)} />}
    </section>
  );
}
