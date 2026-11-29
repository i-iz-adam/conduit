import { useEffect, useState } from "react";
import { ipc, type AuditEntry, type PolicyView, type ProviderKind, type ToolTier, type VaultStatus, type VerifyConfigView } from "../lib/ipc";
import { useRouter } from "../stores/router";
import { useNow } from "../lib/useNow";
import { ProviderSection } from "../components/settings/ProviderSection";
import { AddProviderModal } from "../components/settings/AddProviderModal";
import { ModelBrowser, type BrowserMode } from "../components/settings/ModelBrowser";
import { useToasts } from "../stores/toasts";
import type { ChosenView } from "../lib/ipc";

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

const TIER_ROWS: { cat: "file_write" | "terminal" | "git" | "github"; key: "fileWrite" | "terminal" | "git" | "github"; title: string; hint: string }[] = [
  { cat: "file_write", key: "fileWrite", title: "Workspace File Writes", hint: "write_file and str_replace inside a worktree" },
  { cat: "terminal", key: "terminal", title: "Terminal Execution (Worktree)", hint: "cargo, pnpm, node, read-only git, and the verification gate" },
  { cat: "git", key: "git", title: "Git Commits", hint: "commits on conduit/* branches; nothing is ever pushed in this slice" },
  { cat: "github", key: "github", title: "GitHub Writes", hint: "comments (later reviews and merges); they leave your machine, so Card is the safe setting" },
];

function ApprovalTiers() {
  const [p, setP] = useState<PolicyView | null>(null);
  useEffect(() => { void ipc.policyGet().then(setP).catch(() => undefined); }, []);
  const set = (cat: "file_write" | "terminal" | "git" | "github", tier: ToolTier) => void ipc.policySet(cat, tier).then(setP).catch(() => undefined);
  const opts: { t: ToolTier; label: string; on: string }[] = [
    { t: "auto", label: "Auto-Allow", on: "border-emerald-500/30 bg-emerald-500/20 text-emerald-300" },
    { t: "card", label: "Approval Card", on: "border-amber-500/30 bg-amber-500/20 text-amber-300" },
    { t: "deny", label: "Hard Deny", on: "border-rose-500/30 bg-rose-500/20 text-rose-300" },
  ];
  return (
    <div className="rounded-2xl border bg-slatecard p-4">
      <div className="text-xs font-semibold text-white">Action Approval Tiers</div>
      <div className="mt-0.5 text-[11px] text-slate-400">Reads inside the workspace always run automatically. Anything that changes something shows an approval card with the exact diff or command first. Edits only ever happen inside a worktree, never your main folder.</div>
      <div className="mt-3 space-y-2">
        {TIER_ROWS.map((r) => (
          <div key={r.cat} className="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-obsidian p-3">
            <div>
              <div className="text-xs font-semibold text-slate-100">{r.title}</div>
              <div className="font-mono text-[10px] text-slate-500">{r.hint}</div>
            </div>
            <div className="flex gap-1.5">
              {opts.map((o) => (
                <button key={o.t} onClick={() => set(r.cat, o.t)} className={`rounded-lg border px-2.5 py-1 text-[10px] font-semibold ${p?.[r.key] === o.t ? o.on : "border-transparent text-slate-500 hover:text-slate-200"}`}>{o.label}</button>
              ))}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

function VerifySettings() {
  const [cfg, setCfg] = useState<VerifyConfigView | null>(null);
  const [retries, setRetries] = useState(3);
  useEffect(() => { void ipc.verifyGetConfig().then((c) => { setCfg(c); setRetries(c.maxRetries); }).catch(() => undefined); }, []);
  const save = (n: number) => { setRetries(n); if (cfg) void ipc.verifySetConfig(cfg.configured ? cfg.steps : [], n).then(setCfg).catch(() => undefined); };
  return (
    <div className="rounded-2xl border bg-slatecard p-4">
      <div className="flex items-center justify-between gap-3">
        <div>
          <div className="text-xs font-semibold text-white">Verification Gate</div>
          <div className="mt-0.5 text-[11px] text-slate-400">Commands are argv lists run without a shell. {cfg && !cfg.configured ? "Auto-detected from the project layout." : "Custom steps saved for this workspace."}</div>
        </div>
        <label className="flex items-center gap-2 font-mono text-[10px] text-slate-400">
          agent retries
          <select value={retries} onChange={(e) => save(Number(e.target.value))} className="rounded-lg border bg-obsidian px-2 py-1 text-[11px] text-slate-200">
            {[0, 1, 2, 3, 4, 5, 8, 10].map((n) => <option key={n} value={n}>{n}</option>)}
          </select>
        </label>
      </div>
      <div className="mt-3 space-y-1.5">
        {cfg === null && <div className="font-mono text-[11px] text-slate-500">Open a workspace to see its steps.</div>}
        {cfg?.steps.map((s) => (
          <div key={s.id} className="flex items-center gap-2 rounded-lg border bg-obsidian px-2.5 py-1.5 font-mono text-[11px]">
            <span className="text-cyan-300">$ {s.argv.join(" ")}</span>
            <span className="text-slate-600">({s.cwd})</span>
            {s.buildOnly && <span className="ml-auto rounded border px-1.5 text-[9px] uppercase text-slate-400">on request</span>}
          </div>
        ))}
        {cfg && cfg.steps.length === 0 && <div className="font-mono text-[11px] text-slate-500">No Cargo.toml or package.json typecheck script found, so there is nothing to verify yet.</div>}
      </div>
    </div>
  );
}

const AUDIT_CHIP: Record<string, string> = {
  ALLOWED: "border-emerald-500/30 bg-emerald-500/15 text-emerald-300",
  APPROVED: "border-indigo-500/30 bg-indigo-500/15 text-indigo-300",
  DENIED: "border-rose-500/30 bg-rose-500/15 text-rose-300",
  FAILOVER: "border-amber-500/30 bg-amber-500/15 text-amber-300",
};

function AuditLog() {
  const [rows, setRows] = useState<AuditEntry[]>([]);
  const load = () => void ipc.auditRecent(60).then(setRows).catch(() => undefined);
  useEffect(load, []);
  return (
    <div className="rounded-2xl border bg-slatecard p-4">
      <div className="mb-2 flex items-center justify-between">
        <div className="font-mono text-[10px] uppercase tracking-wider text-slate-500">Audit log</div>
        <button onClick={load} className="text-[10px] text-slate-500 hover:text-slate-200">Refresh</button>
      </div>
      <div className="max-h-72 space-y-1 overflow-y-auto">
        {rows.length === 0 && <div className="font-mono text-[11px] text-slate-500">No decisions recorded yet.</div>}
        {rows.map((a) => (
          <div key={a.id} className="flex items-center gap-2 font-mono text-[10px]">
            <span className="shrink-0 text-slate-600">{new Date(a.ts * 1000).toLocaleTimeString()}</span>
            <span className={`shrink-0 rounded border px-1.5 py-0.5 text-[9px] ${AUDIT_CHIP[a.status] ?? "text-slate-300"}`}>{a.status}</span>
            <span className="shrink-0 text-slate-500">{a.actor}</span>
            <span className="truncate text-slate-300" title={a.action}>{a.action}</span>
          </div>
        ))}
      </div>
    </div>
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
      <ApprovalTiers />
      <VerifySettings />
      <AuditLog />
    </div>
  );
}


const CHOSEN_NOTE: Record<ChosenView["status"], string> = {
  ready: "",
  cooldown: "cooling down after an error",
  nokey: "its provider has no API key",
  disabled: "its provider is switched off",
  unavailable: "the provider no longer lists it",
  removed: "its provider was deleted",
};

function ChosenRow({ title, hint, chosen, emptyLabel, onChoose, onClear }: { title: string; hint: string; chosen: ChosenView | null; emptyLabel: string; onChoose: () => void; onClear: () => void }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-obsidian p-3">
      <div className="min-w-0">
        <div className="text-xs font-semibold text-slate-100">{title}</div>
        <div className="text-[11px] text-slate-500">{hint}</div>
        <div className="mt-1.5 flex flex-wrap items-center gap-2">
          {chosen ? (
            <>
              <span className="rounded-lg border border-indigo-500/30 bg-indigo-500/15 px-2 py-0.5 font-mono text-[11px] text-indigo-200">{chosen.accountLabel} / {chosen.label}</span>
              {chosen.status !== "ready" && <span className="font-mono text-[10px] text-amber-300">not usable right now: {CHOSEN_NOTE[chosen.status]}</span>}
            </>
          ) : <span className="font-mono text-[11px] text-slate-500">{emptyLabel}</span>}
        </div>
      </div>
      <div className="flex gap-2 text-[11px]">
        <button onClick={onChoose} className="rounded-lg border bg-slatecard px-3 py-1.5 font-semibold text-indigo-300 hover:bg-surface">{chosen ? "Change…" : "Choose…"}</button>
        {chosen && <button onClick={onClear} className="rounded-lg border bg-slatecard px-3 py-1.5 font-semibold text-slate-300 hover:bg-surface">{emptyLabel.startsWith("Auto") ? "Back to Auto" : "Clear"}</button>}
      </div>
    </div>
  );
}

function ModelSelection() {
  const { state, setPin, setFallbackModel, setPinFallback, setPinPipeline } = useRouter();
  const [picker, setPicker] = useState<BrowserMode | null>(null);
  return (
    <div className="rounded-2xl border bg-slatecard p-4">
      <div className="text-xs font-semibold text-white">Model Selection</div>
      <div className="mt-0.5 text-[11px] text-slate-400">Auto (above) keeps rotating across your free tiers. Pin a model to override it for chat, and choose a safety-net model for when every free option is down.</div>
      <div className="mt-3 space-y-2">
        <ChosenRow
          title="Chat model"
          hint="Chat uses exactly this model instead of Auto, even if it is paid or not in Auto."
          chosen={state?.pin ?? null}
          emptyLabel="Auto: the router picks per mode"
          onChoose={() => setPicker("pin")}
          onClear={() => void setPin(null, null)}
        />
        {state?.pin && (
          <div className="flex flex-wrap gap-2 pl-1">
            <Toggle on={!!state.pinFallback} onClick={() => void setPinFallback(!state.pinFallback)} label={state.pinFallback ? "If it fails: fall back to Auto" : "If it fails: show the error"} />
            <Toggle on={!!state.pinPipeline} onClick={() => void setPinPipeline(!state.pinPipeline)} label={state.pinPipeline ? "Also used for issue runs" : "Issue runs keep using Auto"} />
          </div>
        )}
        <ChosenRow
          title="Fallback when free options fail"
          hint="Used only after every Auto option has failed or is exhausted (429s, caps, outages). Each new message tries Auto first again, so free tiers take over as soon as they work. Not limited by “Paid fallback”: choosing it is the permission."
          chosen={state?.fallback ?? null}
          emptyLabel="None: a failure shows an error"
          onChoose={() => setPicker("fallback")}
          onClear={() => void setFallbackModel(null, null)}
        />
      </div>
      {picker && <ModelBrowser mode={picker} onClose={() => setPicker(null)} />}
    </div>
  );
}

export function SettingsView() {
  const [tab, setTab] = useState<Tab>("providers");
  const [adding, setAdding] = useState<ProviderKind | null>(null);
  const { state, fetchedAt, refresh, setStrategy, setAllowPaid, simulate429, clearCooldowns } = useRouter();
  const [refreshingAll, setRefreshingAll] = useState(false);
  const refreshAll = async () => {
    setRefreshingAll(true);
    try {
      const rs = await ipc.providerRefreshAll();
      const ok = rs.filter((r) => r.ok).length;
      useToasts.getState().push(`Model lists refreshed: ${ok} of ${rs.length} providers${rs.length - ok ? " (the rest need a key or failed; see each provider)" : ""}`, ok === rs.length ? "emerald" : "amber");
      await refresh();
    } catch (e) {
      useToasts.getState().push(String(e), "rose");
    }
    setRefreshingAll(false);
  };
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
            <button onClick={() => void refreshAll()} disabled={refreshingAll} className="rounded-lg border bg-slatecard px-3 py-1.5 text-xs font-semibold text-slate-300 hover:bg-surface disabled:opacity-60">{refreshingAll ? "Fetching…" : "Refresh all models"}</button>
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

            <ModelSelection />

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
