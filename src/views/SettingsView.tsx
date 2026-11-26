import { useEffect, useState } from "react";
import { ipc, type ProviderKind, type VaultStatus } from "../lib/ipc";
import { useRouter } from "../stores/router";
import { useNow } from "../lib/useNow";
import { ProviderSection } from "../components/settings/ProviderSection";
import { AddProviderModal } from "../components/settings/AddProviderModal";

type Tab = "providers" | "security";

function Toggle({ on, onClick, label }: { on: boolean; onClick: () => void; label: string }) {
  return (
    <button
      onClick={onClick}
      className={`rounded-lg border px-3 py-1.5 text-xs font-semibold ${on ? "border-indigo-500/30 bg-indigo-500/20 text-indigo-300" : "text-slate-400 hover:text-white"}`}
    >
      {label}
    </button>
  );
}

function Security() {
  const [v, setV] = useState<VaultStatus | null>(null);
  useEffect(() => { void ipc.vaultStatus().then(setV).catch(() => setV({ backend: "unknown", ok: false, message: "Could not reach the vault" })); }, []);
  const ok = v?.ok ?? false;
  return (
    <div className="mx-auto max-w-4xl space-y-5">
      <div className={`flex items-center justify-between gap-4 rounded-2xl border p-4 ${v === null ? "bg-slatecard" : ok ? "border-emerald-500/30 bg-emerald-500/10" : "border-rose-500/30 bg-rose-500/10"}`}>
        <div>
          <div className={`text-xs font-semibold ${ok ? "text-emerald-300" : "text-rose-300"}`}>
            {v === null ? "Checking OS keyring…" : ok ? "OS Keyring Vault Active — Secrets Never Exposed to WebView" : "OS Keyring unavailable"}
          </div>
          <div className="mt-0.5 text-[11px] text-slate-400">{v ? `${v.backend}. ${v.message}` : ""}</div>
        </div>
        <span className={`rounded-full border px-2.5 py-1 font-mono text-[10px] ${ok ? "border-emerald-500/30 bg-emerald-500/20 text-emerald-300" : "border-rose-500/30 bg-rose-500/20 text-rose-300"}`}>{v === null ? "…" : ok ? "Sealed" : "Error"}</span>
      </div>
      <div className="rounded-2xl border bg-slatecard p-4 text-[11px] leading-relaxed text-slate-400">
        Action approval tiers and outbound secret redaction arrive with the tool and connector slices. For now, keys are the only secrets, and they are write-only from the UI.
      </div>
    </div>
  );
}

export function SettingsView() {
  const [tab, setTab] = useState<Tab>("providers");
  const [adding, setAdding] = useState<ProviderKind | null>(null);
  const { state, fetchedAt, refresh, setStrategy, setAllowPaid, simulate429, clearCooldowns } = useRouter();
  const now = useNow(1000);
  const elapsed = (now - fetchedAt) / 1000;

  useEffect(() => { void refresh(); const id = setInterval(() => void refresh(), 20000); return () => clearInterval(id); }, [refresh]);

  // When a cooldown ends locally, refresh so the card flips back to READY.
  const cooldownEnded = state?.providers.some((p) => p.models.some((m) => m.cooldownIn !== null && m.cooldownIn - elapsed <= 0 && m.status === "cooldown"));
  useEffect(() => { if (cooldownEnded) void refresh(); }, [cooldownEnded, refresh]);

  return (
    <div className="flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      <div className="flex shrink-0 items-center justify-between border-b bg-[#0F1217] px-6 py-3">
        <div className="flex items-center gap-2">
          <button onClick={() => setTab("providers")} className={`rounded-lg px-3.5 py-1.5 text-xs font-semibold ${tab === "providers" ? "border border-indigo-500/30 bg-indigo-500/20 text-indigo-300" : "text-slate-400 hover:text-white"}`}>Providers &amp; Auto-Router</button>
          <button onClick={() => setTab("security")} className={`rounded-lg px-3.5 py-1.5 text-xs font-semibold ${tab === "security" ? "border border-indigo-500/30 bg-indigo-500/20 text-indigo-300" : "text-slate-400 hover:text-white"}`}>Security &amp; Sandbox</button>
        </div>
        {tab === "providers" && (
          <div className="flex items-center gap-2">
            <button onClick={() => setAdding("gemini")} className="rounded-lg border bg-slatecard px-3 py-1.5 text-xs font-semibold text-slate-200 hover:bg-surface">+ Add Account</button>
            <button onClick={() => setAdding("openai_compat")} className="rounded-lg border bg-slatecard px-3 py-1.5 text-xs font-semibold text-cyan-300 hover:bg-surface">+ Add Custom Provider</button>
          </div>
        )}
      </div>

      <div className="workbench-grid min-h-0 flex-1 overflow-y-auto p-6">
        {tab === "security" ? <Security /> : (
          <div className="mx-auto max-w-5xl space-y-6">
            <div className="flex flex-wrap items-center justify-between gap-4 rounded-2xl border bg-slatecard p-4">
              <div>
                <div className="text-xs font-semibold text-white">Quota-Aware Auto-Router</div>
                <div className="mt-0.5 text-[11px] text-slate-400">Rotates across free-tier pools &amp; Local Ollama automatically when 429 rate limits hit. Models stop being picked at 90% of their quota.</div>
                <div className="mt-2.5 flex flex-wrap items-center gap-2">
                  <Toggle on={state?.strategy === "free_first"} onClick={() => void setStrategy("free_first")} label="Free-First" />
                  <Toggle on={state?.strategy === "quality_first"} onClick={() => void setStrategy("quality_first")} label="Quality-First" />
                  <span className="mx-1 h-4 w-px bg-borderline" />
                  <Toggle on={!!state?.allowPaid} onClick={() => void setAllowPaid(!state?.allowPaid)} label={state?.allowPaid ? "Paid fallback: on" : "Paid fallback: off"} />
                </div>
              </div>
              <div className="flex gap-2">
                <button onClick={() => void clearCooldowns()} className="rounded-xl border bg-obsidian px-3 py-2 text-xs font-semibold text-slate-300 hover:bg-surface">Clear cooldowns</button>
                <button onClick={() => void simulate429()} className="rounded-xl border border-rose-500/40 bg-rose-500/15 px-4 py-2 text-xs font-semibold text-rose-300 transition-all hover:bg-rose-500/25">Simulate 429 Failover</button>
              </div>
            </div>

            {state === null && <div className="font-mono text-xs text-slate-500">Loading providers…</div>}
            {state?.providers.map((p) => <ProviderSection key={p.account.id} p={p} elapsed={elapsed} />)}

            {state && state.audit.length > 0 && (
              <div className="rounded-2xl border bg-slatecard p-4">
                <div className="mb-2 font-mono text-[10px] uppercase tracking-wider text-slate-500">Recent router audit</div>
                <div className="space-y-1.5">
                  {state.audit.map((a) => (
                    <div key={a.id} className="flex items-start gap-2 font-mono text-[10px] text-slate-400">
                      <span className="shrink-0 rounded bg-amber-500/15 px-1.5 text-amber-300">{a.status}</span>
                      <span className="break-words">{a.action}</span>
                    </div>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
      </div>
      {adding && <AddProviderModal initialKind={adding} onClose={() => setAdding(null)} />}
    </div>
  );
}
