import { useState } from "react";
import { ipc, type ConnectorInstance } from "../../lib/ipc";
import { useToasts } from "../../stores/toasts";
import { connectorErr, useConnectors } from "../../stores/connectors";
import { STATUS_STYLE, resetIn, styleOf } from "./colors";
import { inputCls } from "../ui/Modal";

function Toggle({ on, onClick, disabled, label }: { on: boolean; onClick: () => void; disabled?: boolean; label: string }) {
  return (
    <button onClick={onClick} disabled={disabled} aria-label={label} title={label} className={`relative h-5 w-9 rounded-full transition-colors disabled:opacity-40 ${on ? "bg-accent" : "bg-slate-700"}`}>
      <span className={`absolute left-0.5 top-0.5 h-4 w-4 rounded-full bg-white transition-transform ${on ? "translate-x-4" : ""}`} />
    </button>
  );
}

/** One connector instance: identity, health, and what it may do in the ACTIVE workspace. */
export function InstanceRow({ inst, workspaceId }: { inst: ConnectorInstance; workspaceId: string | null }) {
  const push = useToasts((s) => s.push);
  const refresh = useConnectors((s) => s.refresh);
  const [busy, setBusy] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [token, setToken] = useState("");
  const [confirmRemove, setConfirmRemove] = useState(false);
  const st = styleOf(inst.colorTag);
  const status = STATUS_STYLE[inst.status];
  const binding = workspaceId ? inst.bindings.find((b) => b.workspaceId === workspaceId) : undefined;
  const enabled = binding?.enabled ?? false;
  const rate = inst.health.rate;

  const run = async (fn: () => Promise<unknown>, ok?: string) => {
    setBusy(true);
    try {
      await fn();
      if (ok) push(ok, "emerald");
    } catch (e) {
      push(connectorErr(e), "rose");
    } finally {
      await refresh();
      setBusy(false);
    }
  };

  return (
    <div className={`space-y-3 rounded-2xl border border-l-4 bg-slatecard p-4 ${st.bar}`}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 space-y-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-sm font-semibold text-white">{inst.label}</span>
            <span className={`rounded-full border px-2 py-0.5 font-mono text-[11px] ${st.pill}`}>@{inst.connectorType}:{inst.alias}</span>
            <span className={`rounded-full border px-2 py-0.5 font-mono text-[10px] ${status.cls}`}>{status.label}</span>
            {binding?.isDefault && enabled && <span className="rounded-full border border-indigo-500/30 bg-indigo-500/15 px-2 py-0.5 font-mono text-[10px] text-indigo-300">default here</span>}
          </div>
          <div className="font-mono text-[11px] text-slate-400">
            {inst.identity ? <>as <span className="text-slate-200">{inst.identity}</span></> : "not verified yet"}
            {inst.apiBase !== "https://api.github.com" && <> · {inst.apiBase}</>}
            {inst.health.scopes && inst.health.scopes.length > 0 && <> · scopes: {inst.health.scopes.join(", ")}</>}
          </div>
          <div className="font-mono text-[10px] text-slate-500">
            {rate ? <>rate limit {rate.remaining}/{rate.limit}, resets in {resetIn(rate.resetAt)}</> : "rate limit: not seen yet"}
            {inst.health.tokenExpiresAt && <> · token expires {inst.health.tokenExpiresAt}</>}
            {!inst.hasKey && <span className="text-amber-300"> · token missing from the OS keyring</span>}
          </div>
          {inst.lastError && inst.status !== "connected" && <div className="rounded-lg border border-rose-500/25 bg-rose-500/10 px-2.5 py-1.5 font-mono text-[10px] leading-relaxed text-rose-300">{inst.lastError}</div>}
        </div>
        <div className="flex items-center gap-2">
          <button disabled={busy} onClick={() => void run(() => ipc.connectorTest(inst.id))} className="rounded-lg border bg-obsidian px-2.5 py-1 font-mono text-[11px] text-emerald-400 hover:bg-[#1B1F28] disabled:opacity-50">{busy ? "…" : "Test"}</button>
          <button onClick={() => { setReplacing((v) => !v); setToken(""); }} className="rounded-lg border bg-obsidian px-2.5 py-1 font-mono text-[11px] text-slate-300 hover:bg-[#1B1F28]">Replace token</button>
          {confirmRemove ? (
            <button onClick={() => void run(() => ipc.connectorRemove(inst.id), "Removed the connection and its keyring entry")} className="rounded-lg border border-rose-500/50 bg-rose-500/25 px-2.5 py-1 text-[11px] font-semibold text-rose-200">Confirm remove</button>
          ) : (
            <button onClick={() => { setConfirmRemove(true); setTimeout(() => setConfirmRemove(false), 4000); }} className="rounded-lg border border-rose-500/25 bg-rose-500/10 px-2.5 py-1 text-[11px] text-rose-300 hover:bg-rose-500/20">Remove</button>
          )}
        </div>
      </div>

      {replacing && (
        <form className="flex gap-2" onSubmit={(e) => { e.preventDefault(); void run(async () => { await ipc.connectorSetToken(inst.id, token); setToken(""); setReplacing(false); }, "Token replaced and re-verified"); }}>
          <input type="password" autoComplete="off" spellCheck={false} value={token} onChange={(e) => setToken(e.target.value)} placeholder="new token (checked with GitHub before it replaces the old one)" className={`${inputCls} font-mono text-xs`} />
          <button disabled={busy || !token} className="rounded-lg bg-accent px-3 text-xs font-semibold text-white disabled:opacity-50">Verify</button>
        </form>
      )}

      <div className="flex flex-wrap items-center gap-3 border-t pt-3 text-[11px] text-slate-400">
        {workspaceId ? (
          <>
            <span>Active in this workspace</span>
            <Toggle on={enabled} label={enabled ? "Turn off for this workspace" : "Turn on for this workspace"} onClick={() => void run(() => ipc.connectorBind(inst.id, workspaceId, !enabled, false))} />
            {enabled && !binding?.isDefault && <button onClick={() => void run(() => ipc.connectorBind(inst.id, workspaceId, true, true))} className="rounded-md border px-2 py-0.5 font-mono text-[10px] text-indigo-300 hover:bg-indigo-500/10">Make default</button>}
            {!enabled && <span className="font-mono text-[10px] text-slate-500">off: its mail, issues and tokens stay out of this workspace</span>}
          </>
        ) : (
          <span className="font-mono text-[10px] text-slate-500">Open a workspace to turn this connection on for it.</span>
        )}
      </div>
    </div>
  );
}
