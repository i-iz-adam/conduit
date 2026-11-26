import { useState, type FormEvent } from "react";
import { ipc, type ProviderKind, type Tier } from "../../lib/ipc";
import { Modal, inputCls, labelCls } from "../ui/Modal";
import { useToasts } from "../../stores/toasts";
import { useRouter } from "../../stores/router";

const KINDS: { id: ProviderKind; label: string; urlHint?: string; modelHint: string }[] = [
  { id: "openai_compat", label: "OpenAI-compatible (custom base URL)", urlHint: "https://api.example.com/v1", modelHint: "qwen3-coder-32b" },
  { id: "gemini", label: "Google Gemini", modelHint: "gemini-3.5-flash" },
  { id: "anthropic", label: "Anthropic", modelHint: "claude-sonnet-5-5" },
  { id: "openai", label: "OpenAI", modelHint: "your model id" },
  { id: "ollama", label: "Ollama (local)", urlHint: "http://localhost:11434", modelHint: "qwen2.5-coder:14b" },
];

export function AddProviderModal({ initialKind, onClose }: { initialKind: ProviderKind; onClose: () => void }) {
  const [kind, setKind] = useState<ProviderKind>(initialKind);
  const [label, setLabel] = useState("");
  const [url, setUrl] = useState("");
  const [model, setModel] = useState("");
  const [key, setKey] = useState("");
  const [tier, setTier] = useState<Tier>(initialKind === "ollama" ? "local" : "free");
  const [rpm, setRpm] = useState("30");
  const [rpd, setRpd] = useState("500");
  const [busy, setBusy] = useState(false);
  const push = useToasts((s) => s.push);
  const def = KINDS.find((k) => k.id === kind)!;
  const needsUrl = kind === "openai_compat" || kind === "ollama";
  const showKey = kind !== "ollama";

  const changeKind = (k: ProviderKind) => {
    setKind(k);
    if (k === "ollama") setTier("local");
    else if (tier === "local") setTier("free");
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const rpdN = Math.max(0, Number(rpd) || 0);
      await ipc.providerAdd({
        kind,
        label,
        tier,
        baseUrl: needsUrl ? url : undefined,
        apiKey: key || undefined,
        models: [{
          modelId: model,
          windowType: tier === "local" ? "unlimited" : rpdN > 0 ? "rpd" : "rpm",
          limit: tier === "local" ? 0 : rpdN > 0 ? rpdN : Math.max(0, Number(rpm) || 0),
          rpmLimit: tier === "local" || rpdN === 0 ? 0 : Math.max(0, Number(rpm) || 0),
        }],
      });
      setKey(""); // never keep the secret around in component state
      push(key ? "Provider added & key sealed in OS Keyring" : "Provider added", "emerald");
      await useRouter.getState().refresh();
      onClose();
    } catch (err) {
      push(String(err), "rose");
      setBusy(false);
    }
  };

  return (
    <Modal title={initialKind === "openai_compat" ? "Add Custom Provider (OpenAI-Compatible)" : "Add Provider Account"} onClose={onClose} wide>
      <form onSubmit={submit} className="space-y-3 p-5 text-xs">
        {initialKind !== "openai_compat" && (
          <div>
            <label className={labelCls}>Provider type</label>
            <select value={kind} onChange={(e) => changeKind(e.target.value as ProviderKind)} className={inputCls}>
              {KINDS.map((k) => <option key={k.id} value={k.id}>{k.label}</option>)}
            </select>
          </div>
        )}
        <div className="grid grid-cols-2 gap-3">
          <div><label className={labelCls}>Provider Name</label><input required value={label} onChange={(e) => setLabel(e.target.value)} placeholder="e.g. DeepInfra / Work Anthropic" className={inputCls} /></div>
          <div>
            <label className={labelCls}>Tier</label>
            <select value={tier} onChange={(e) => setTier(e.target.value as Tier)} className={inputCls}>
              <option value="free">Free</option><option value="subscription">Subscription</option><option value="local">Local</option><option value="paid">Paid</option>
            </select>
          </div>
        </div>
        {needsUrl && <div><label className={labelCls}>Base URL</label><input required value={url} onChange={(e) => setUrl(e.target.value)} placeholder={def.urlHint} className={`${inputCls} font-mono`} /></div>}
        <div className="grid grid-cols-2 gap-3">
          <div><label className={labelCls}>Model ID</label><input required value={model} onChange={(e) => setModel(e.target.value)} placeholder={def.modelHint} className={`${inputCls} font-mono text-cyan-300`} /></div>
          {showKey && (
            <div>
              <label className={labelCls}>API Key (OS Keyring)</label>
              <input type="password" autoComplete="off" spellCheck={false} value={key} onChange={(e) => setKey(e.target.value)} placeholder={kind === "openai_compat" ? "optional for local servers" : "paste key"} className={`${inputCls} font-mono`} />
            </div>
          )}
        </div>
        {tier !== "local" && (
          <div className="grid grid-cols-2 gap-3">
            <div><label className={labelCls}>RPM Limit</label><input type="number" min={0} value={rpm} onChange={(e) => setRpm(e.target.value)} className={`${inputCls} font-mono`} /></div>
            <div><label className={labelCls}>RPD Limit (0 = none)</label><input type="number" min={0} value={rpd} onChange={(e) => setRpd(e.target.value)} className={`${inputCls} font-mono`} /></div>
          </div>
        )}
        <p className="text-[11px] text-slate-500">The key goes straight into your OS keyring. You can add more models to the account afterwards by adding another account with the same URL.</p>
        <button disabled={busy} type="submit" className="w-full rounded-xl bg-[#06B6D4] py-2 font-semibold text-obsidian hover:bg-cyan-400 disabled:opacity-60">Save Provider</button>
      </form>
    </Modal>
  );
}
