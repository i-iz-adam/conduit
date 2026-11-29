import { useEffect, useMemo, useState, type FormEvent } from "react";
import { ipc, type Preset, type ProviderKind, type Tier } from "../../lib/ipc";
import { Modal, inputCls, labelCls } from "../ui/Modal";
import { useToasts } from "../../stores/toasts";
import { useRouter } from "../../stores/router";

const TIER_DOT: Record<string, string> = { free: "bg-emerald-400", local: "bg-cyan-400", subscription: "bg-indigo-400", paid: "bg-amber-400" };

export function AddProviderModal({ initialKind, onClose }: { initialKind: ProviderKind; onClose: () => void }) {
  const [presets, setPresets] = useState<Preset[]>([]);
  const [chosen, setChosen] = useState<Preset | null>(null);
  const [filter, setFilter] = useState("");
  const [label, setLabel] = useState("");
  const [url, setUrl] = useState("");
  const [key, setKey] = useState("");
  const [tier, setTier] = useState<Tier>("paid");
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState(false);
  const push = useToasts((s) => s.push);

  const pick = (p: Preset) => {
    setChosen(p);
    setLabel(p.label === "Other OpenAI-compatible endpoint" ? "" : p.label);
    setUrl(p.baseUrl ?? "");
    setTier(p.tier);
    setKey("");
    setModel("");
  };

  useEffect(() => {
    void ipc.providerPresets().then((ps) => {
      setPresets(ps);
      if (initialKind === "openai_compat") {
        const c = ps.find((p) => p.id === "custom");
        if (c) pick(c);
      }
    }).catch((e) => push(String(e), "rose"));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const shown = useMemo(() => {
    const n = filter.trim().toLowerCase();
    return presets.filter((p) => !n || p.label.toLowerCase().includes(n) || p.id.includes(n));
  }, [presets, filter]);

  const needsUrl = chosen && (chosen.kind === "openai_compat" || chosen.kind === "ollama");
  const showKey = chosen && chosen.kind !== "ollama";

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!chosen) return;
    setBusy(true);
    try {
      const id = model.trim();
      await ipc.providerAdd({
        kind: chosen.kind,
        label,
        tier,
        baseUrl: needsUrl ? url : undefined,
        apiKey: key || undefined,
        models: id ? [{ modelId: id, windowType: "unlimited", limit: 0 }] : [],
      });
      setKey(""); // never keep the secret around in component state
      push(key ? "Provider added. Key sealed; fetching its live model list…" : "Provider added. Fetching its live model list…", "emerald");
      await useRouter.getState().refresh();
      onClose();
    } catch (err) {
      push(String(err), "rose");
      setBusy(false);
    }
  };

  if (!chosen) {
    return (
      <Modal title="Add a provider" onClose={onClose} wide>
        <div className="space-y-3 p-5 text-xs">
          <input autoFocus value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Search providers…" className={inputCls} />
          <div className="grid max-h-[50vh] grid-cols-2 gap-2 overflow-y-auto pr-1">
            {shown.map((p) => (
              <button key={p.id} type="button" onClick={() => pick(p)} className="flex items-center gap-2 rounded-xl border bg-obsidian px-3 py-2 text-left hover:border-indigo-500/50 hover:bg-surface">
                <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${TIER_DOT[p.tier]}`} />
                <span className="min-w-0 truncate text-slate-100">{p.label}</span>
              </button>
            ))}
            {shown.length === 0 && <div className="col-span-2 p-3 text-slate-500">No match. Pick “Other OpenAI-compatible endpoint” to add any server by URL.</div>}
          </div>
          <p className="text-[11px] text-slate-500">You never type model names: the list is fetched live from the provider as soon as the key is saved, and refreshed automatically.</p>
        </div>
      </Modal>
    );
  }

  return (
    <Modal title={`Add ${chosen.label}`} onClose={onClose} wide>
      <form onSubmit={submit} className="space-y-3 p-5 text-xs">
        {chosen.note && <p className="rounded-lg border bg-obsidian px-3 py-2 text-[11px] text-slate-400">{chosen.note}</p>}
        <div className="grid grid-cols-2 gap-3">
          <div><label className={labelCls}>Name</label><input required value={label} onChange={(e) => setLabel(e.target.value)} placeholder="e.g. Work Anthropic" className={inputCls} /></div>
          <div>
            <label className={labelCls}>Tier</label>
            <select value={tier} onChange={(e) => setTier(e.target.value as Tier)} className={inputCls}>
              <option value="free">Free</option><option value="subscription">Subscription</option><option value="local">Local</option><option value="paid">Paid</option>
            </select>
          </div>
        </div>
        {needsUrl && <div><label className={labelCls}>Base URL</label><input required value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://api.example.com/v1" className={`${inputCls} font-mono`} /></div>}
        {showKey && (
          <div>
            <label className={labelCls}>API key (goes straight to the OS keyring){chosen.needsKey ? "" : " — optional"}</label>
            <input type="password" autoComplete="off" spellCheck={false} value={key} onChange={(e) => setKey(e.target.value)} placeholder={chosen.keyHint || (chosen.needsKey ? "paste key" : "optional for local servers")} className={`${inputCls} font-mono`} />
            {chosen.signup && <div className="mt-1 font-mono text-[10px] text-slate-600">Get one at {chosen.signup}</div>}
          </div>
        )}
        <details className="rounded-lg border bg-obsidian px-3 py-2">
          <summary className="cursor-pointer text-[11px] text-slate-400">Add a model by id (optional)</summary>
          <input value={model} onChange={(e) => setModel(e.target.value)} placeholder="only if the provider's list does not show it" className={`${inputCls} mt-2 font-mono text-cyan-300`} />
        </details>
        <p className="text-[11px] text-slate-500">Models are fetched live after saving. {tier === "free" ? "Free accounts start with no limits set: edit a model's limits (or just let 429 failover handle it)." : ""}</p>
        <div className="flex gap-2">
          {initialKind !== "openai_compat" && <button type="button" onClick={() => setChosen(null)} className="rounded-xl border bg-slatecard px-4 py-2 font-semibold text-slate-300 hover:bg-surface">Back</button>}
          <button disabled={busy} type="submit" className="flex-1 rounded-xl bg-[#06B6D4] py-2 font-semibold text-obsidian hover:bg-cyan-400 disabled:opacity-60">Save Provider</button>
        </div>
      </form>
    </Modal>
  );
}
