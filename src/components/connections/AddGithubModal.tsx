import { useMemo, useState, type FormEvent } from "react";
import { ipc, type ColorTag } from "../../lib/ipc";
import { Modal, inputCls, labelCls } from "../ui/Modal";
import { useToasts } from "../../stores/toasts";
import { connectorErr, useConnectors } from "../../stores/connectors";
import { COLOR_ORDER, nextColor, styleOf } from "./colors";

/** "Verify & Seal in Keyring": the token is checked against GitHub first and only then written to the OS keyring. */
export function AddGithubModal({ onClose, hasWorkspace }: { onClose: () => void; hasWorkspace: boolean }) {
  // Select the stable array and filter outside the selector: a selector that returns a NEW array on every call makes
  // zustand v5 re-render forever, React gives up, and the whole window goes blank.
  const instances = useConnectors((s) => s.instances);
  const existing = useMemo(() => instances.filter((i) => i.connectorType === "github"), [instances]);
  const [label, setLabel] = useState("");
  const [alias, setAlias] = useState(existing.length === 0 ? "self-dev" : "");
  const [color, setColor] = useState<ColorTag>(nextColor(existing.map((i) => i.colorTag)));
  const [token, setToken] = useState("");
  const [enterprise, setEnterprise] = useState(false);
  const [apiBase, setApiBase] = useState("");
  const [bind, setBind] = useState(hasWorkspace);
  const [makeDefault, setMakeDefault] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const push = useToasts((s) => s.push);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const v = await ipc.connectorGithubAdd({ alias, label: label || alias, colorTag: color, token, apiBase: enterprise ? apiBase : undefined, bindActive: bind, makeDefault: bind && makeDefault });
      setToken(""); // never keep the secret in component state
      push(`Connected @github:${v.alias} as ${v.identity} and sealed the token in the OS keyring`, "emerald");
      await useConnectors.getState().refresh();
      onClose();
    } catch (err) {
      setError(connectorErr(err));
      setBusy(false);
    }
  };

  return (
    <Modal title="Add GitHub Instance (Personal Access Token)" onClose={onClose} wide>
      <form onSubmit={submit} className="space-y-3 p-5 text-xs">
        <div className="grid grid-cols-2 gap-3">
          <div><label className={labelCls}>Label</label><input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="e.g. Conduit Self-Dev" className={inputCls} /></div>
          <div><label className={labelCls}>@Alias</label><input required value={alias} onChange={(e) => setAlias(e.target.value)} placeholder="self-dev" className={`${inputCls} font-mono text-cyan-300`} /></div>
        </div>
        <div>
          <label className={labelCls}>Color Tag</label>
          <div className="flex gap-2">
            {COLOR_ORDER.map((c) => (
              <button type="button" key={c} onClick={() => setColor(c)} aria-label={c} className={`flex h-7 items-center gap-1.5 rounded-full border px-2.5 font-mono text-[10px] ${styleOf(c).pill} ${color === c ? "ring-1 ring-white/60" : "opacity-60 hover:opacity-100"}`}>
                <span className={`h-2 w-2 rounded-full ${styleOf(c).dot}`} />{c}
              </button>
            ))}
          </div>
        </div>
        <div>
          <label className={labelCls}>Personal Access Token (OS Keyring)</label>
          <input required type="password" autoComplete="off" spellCheck={false} value={token} onChange={(e) => setToken(e.target.value)} placeholder="github_pat_… or ghp_…" className={`${inputCls} font-mono`} />
          <p className="mt-1 text-[11px] leading-relaxed text-slate-500">
            Fine-grained token for just the repo Conduit works on, with <span className="text-slate-300">Issues</span>, <span className="text-slate-300">Pull requests</span> and <span className="text-slate-300">Contents</span> read/write (add <span className="text-slate-300">Checks</span>/<span className="text-slate-300">Commit statuses</span> read to see CI). Conduit checks it with GitHub before saving.
          </p>
        </div>
        <label className="flex items-center gap-2 text-slate-300"><input type="checkbox" checked={enterprise} onChange={(e) => setEnterprise(e.target.checked)} /> GitHub Enterprise Server</label>
        {enterprise && <div><label className={labelCls}>API base URL</label><input value={apiBase} onChange={(e) => setApiBase(e.target.value)} placeholder="https://github.example.com/api/v3" className={`${inputCls} font-mono`} /></div>}
        <label className="flex items-center gap-2 text-slate-300"><input type="checkbox" checked={bind} disabled={!hasWorkspace} onChange={(e) => setBind(e.target.checked)} /> Turn on for the active workspace{!hasWorkspace && " (open a workspace first)"}</label>
        {bind && <label className="flex items-center gap-2 pl-5 text-slate-300"><input type="checkbox" checked={makeDefault} onChange={(e) => setMakeDefault(e.target.checked)} /> Use it when no @alias is given</label>}
        {error && <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-2 font-mono text-[11px] leading-relaxed text-rose-300">{error}</div>}
        <button disabled={busy} type="submit" className="w-full rounded-xl bg-accent py-2 font-semibold text-white hover:bg-indigo-400 disabled:opacity-60">{busy ? "Checking with GitHub…" : "Verify & Seal in Keyring"}</button>
      </form>
    </Modal>
  );
}
