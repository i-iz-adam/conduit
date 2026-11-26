import { useState, type FormEvent } from "react";
import { ipc, type ModelView, type WindowType } from "../../lib/ipc";
import { Modal, inputCls, labelCls } from "../ui/Modal";
import { useToasts } from "../../stores/toasts";
import { useRouter } from "../../stores/router";

const WINDOWS: { id: WindowType; label: string }[] = [
  { id: "rpd", label: "Requests / day (RPD)" },
  { id: "rpm", label: "Requests / minute (RPM)" },
  { id: "tpm", label: "Tokens / minute (TPM)" },
  { id: "5h_window", label: "Requests / 5-hour window" },
  { id: "unlimited", label: "Unlimited (local)" },
];

export function LimitsModal({ model, onClose }: { model: ModelView; onClose: () => void }) {
  const [windowType, setWindowType] = useState<WindowType>(model.windowType);
  const [limit, setLimit] = useState(String(model.limit));
  const [rpm, setRpm] = useState(String(model.rpmLimit));
  const [tpm, setTpm] = useState(String(model.tpmLimit));
  const [busy, setBusy] = useState(false);
  const push = useToasts((s) => s.push);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      await ipc.modelSetLimits(model.id, windowType, Math.max(0, Number(limit) || 0), Math.max(0, Number(rpm) || 0), Math.max(0, Number(tpm) || 0));
      push("Limits saved", "emerald");
      await useRouter.getState().refresh();
      onClose();
    } catch (err) {
      push(String(err), "rose");
      setBusy(false);
    }
  };

  return (
    <Modal title={`Limits: ${model.displayName}`} onClose={onClose}>
      <form onSubmit={submit} className="space-y-3 p-5 text-xs">
        {model.sourceNote && <p className="rounded-lg border bg-obsidian p-2.5 text-[11px] leading-relaxed text-slate-400">{model.sourceNote}</p>}
        <div>
          <label className={labelCls}>Primary window</label>
          <select value={windowType} onChange={(e) => setWindowType(e.target.value as WindowType)} className={inputCls}>
            {WINDOWS.map((w) => <option key={w.id} value={w.id}>{w.label}</option>)}
          </select>
        </div>
        <div className="grid grid-cols-3 gap-3">
          <div><label className={labelCls}>Limit (0 = none)</label><input type="number" min={0} value={limit} onChange={(e) => setLimit(e.target.value)} className={`${inputCls} font-mono`} /></div>
          <div><label className={labelCls}>Extra RPM</label><input type="number" min={0} value={rpm} onChange={(e) => setRpm(e.target.value)} className={`${inputCls} font-mono`} /></div>
          <div><label className={labelCls}>Extra TPM</label><input type="number" min={0} value={tpm} onChange={(e) => setTpm(e.target.value)} className={`${inputCls} font-mono`} /></div>
        </div>
        <p className="text-[11px] text-slate-500">Saving resets this model's usage counter and marks the figures as confirmed by you. Response headers still correct the counters at runtime.</p>
        <button disabled={busy} type="submit" className="w-full rounded-xl bg-[#06B6D4] py-2 font-semibold text-obsidian hover:bg-cyan-400 disabled:opacity-60">Save limits</button>
      </form>
    </Modal>
  );
}
