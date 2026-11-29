import { useEffect, useRef, useState, type FormEvent } from "react";
import { useChat, type ChatItem } from "../../stores/chat";
import { useRouter } from "../../stores/router";
import type { AutoMode } from "../../lib/ipc";
import { useWorktrees } from "../../stores/worktrees";
import { useApp, useActiveWorkspace } from "../../stores/app";
import { useCards } from "../../stores/cards";
import { lensOfKind } from "../cards/registry";
import { Markdown } from "./Markdown";
import { ModelBrowser } from "../settings/ModelBrowser";

const MODES: { id: AutoMode; label: string }[] = [
  { id: "fast", label: "Fast" },
  { id: "coding", label: "Coding" },
  { id: "reasoning", label: "Reasoning" },
];


/**
 * A tool call stays one compact line in the Conductor (click to expand the output). If the call became a Workbench
 * card, a chip jumps to it; read-only utilities only get one when a later tool consumed their output.
 */
function ToolLine({ item }: { item: Extract<ChatItem, { kind: "tool" }> }) {
  const [open, setOpen] = useState(false);
  const card = useCards((s) => Object.values(s.cards).find((c) => c.callId === item.callId));
  const highlight = useCards((s) => s.highlight);
  const setMode = useApp((s) => s.setWorkbenchMode);
  const showOutput = open || item.status === "error";
  const goToCard = () => {
    if (!card) return;
    setMode(lensOfKind(card.kind) === "github" ? "github" : "ops");
    // Wait a frame in case the mode switch has to mount the card first.
    requestAnimationFrame(() => {
      highlight(card.id);
      document.querySelector(`[data-card-id="${CSS.escape(card.id)}"]`)?.scrollIntoView({ behavior: "smooth", block: "center", inline: "center" });
    });
  };
  return (
    <div className="toast-enter rounded-lg border border-cyan-500/20 bg-cyan-500/5 px-2.5 py-1.5 text-xs">
      <div className="flex items-center gap-2 font-mono text-[11px] text-cyan-300">
        <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${item.status === "running" ? "animate-pulse bg-amber-400" : item.status === "ok" ? "bg-emerald-400" : "bg-rose-400"}`} />
        <button onClick={() => setOpen(!open)} className="flex min-w-0 flex-1 items-center gap-2 text-left" title="Show or hide the output">
          <span className="shrink-0">{item.name}</span>
          <span className="truncate text-cyan-300/50">{item.args}</span>
        </button>
        {card && <button onClick={goToCard} className="shrink-0 rounded border border-indigo-500/30 bg-indigo-500/15 px-1.5 py-0.5 text-[9px] text-indigo-300 hover:bg-indigo-500/30" title="Show this result on the Workbench">card →</button>}
        {item.approval && (
          <span className={`shrink-0 rounded border px-1.5 py-0.5 text-[9px] uppercase ${
            item.approval === "waiting" ? "animate-pulse border-amber-500/30 bg-amber-500/15 text-amber-300"
            : item.approval === "approved" ? "border-emerald-500/30 bg-emerald-500/15 text-emerald-300"
            : "border-rose-500/30 bg-rose-500/15 text-rose-300"}`}>
            {item.approval === "waiting" ? "awaiting approval" : item.approval}
          </span>
        )}
      </div>
      {showOutput && item.output && <div className="mt-1 max-h-48 select-text overflow-auto whitespace-pre-wrap break-words font-mono text-[11px] text-slate-300">{item.output}</div>}
    </div>
  );
}

function Bubble({ item }: { item: ChatItem }) {
  const base = "toast-enter rounded-xl p-2.5 text-xs leading-relaxed whitespace-pre-wrap break-words select-text";
  switch (item.kind) {
    case "user":
      return <div className={`${base} border bg-surface text-slate-100`}>{item.text}</div>;
    case "assistant":
      return (
        <div className="toast-enter select-text break-words rounded-xl border border-indigo-500/20 bg-indigo-500/10 p-2.5 text-xs leading-relaxed text-indigo-200">
          <Markdown text={item.text} />
          {item.streaming && <span className="ml-0.5 inline-block h-3 w-1.5 animate-pulse bg-indigo-300 align-middle" />}
          {item.model && (
            <div className="mt-1.5 font-mono text-[9px] text-indigo-300/60">
              {item.model}
              {item.failovers ? ` • after ${item.failovers} failover${item.failovers === 1 ? "" : "s"}` : ""}
            </div>
          )}
        </div>
      );
    case "tool":
      return <ToolLine item={item} />;
    case "error":
      return <div className={`${base} border border-rose-500/30 bg-rose-500/10 text-rose-300`}>{item.text}</div>;
    case "note":
      return <div className="text-center font-mono text-[10px] text-slate-500">{item.text}</div>;
  }
}

/** Shows what the agent may touch: a worktree (can edit, behind approvals) or the main folder (read-only). */
function ScopeChip() {
  const ws = useActiveWorkspace();
  const setView = useApp((s) => s.setView);
  const { worktrees, refresh } = useWorktrees();
  const running = useChat((s) => s.running);
  useEffect(() => { if (ws) void refresh(); }, [ws?.id, running, refresh]);
  if (!ws) return null;
  const active = worktrees.find((w) => w.active);
  return (
    <button
      onClick={() => setView("director")}
      title={active ? `${active.path}\nClick to manage worktrees` : "Select a worktree in the Director view to let the agent make changes"}
      className={`flex w-full items-center gap-2 border-b px-4 py-1.5 text-left font-mono text-[10px] ${active ? "bg-emerald-500/5 text-emerald-300 hover:bg-emerald-500/10" : "bg-slatecard/60 text-slate-400 hover:bg-surface"}`}
    >
      <span className={`h-1.5 w-1.5 shrink-0 rounded-full ${active ? "bg-emerald-400" : "bg-slate-500"}`} />
      <span className="truncate">{active ? `worktree ${active.branch}` : "main folder · read-only"}</span>
    </button>
  );
}

export function ChatPanel() {
  const { items, running, send, cancel, reset } = useChat();
  const { mode, setMode } = useRouter();
  const pillExists = useRouter((s) => !!s.state?.pill);
  const pin = useRouter((s) => s.state?.pin ?? null);
  const setPin = useRouter((s) => s.setPin);
  const [picking, setPicking] = useState(false);
  const [text, setText] = useState("");
  const endRef = useRef<HTMLDivElement>(null);

  useEffect(() => { endRef.current?.scrollIntoView({ block: "end" }); }, [items]);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!text.trim() || running) return;
    void send(text, mode);
    setText("");
  };

  return (
    <section className="flex min-h-0 w-[27%] min-w-[280px] max-w-[380px] shrink-0 flex-col border-r bg-[#0F1217]">
      <div className="flex shrink-0 items-center justify-between border-b px-4 py-2.5">
        <span className="text-xs font-semibold uppercase tracking-wider text-slate-300">Conductor</span>
        <span className={`rounded-full border px-2 py-0.5 font-mono text-[10px] ${running ? "border-amber-500/30 bg-amber-500/15 text-amber-400" : "border-emerald-500/30 bg-emerald-500/15 text-emerald-300"}`}>
          {running ? "Streaming…" : "Idle"}
        </span>
      </div>

      <ScopeChip />

      <div className="min-h-0 flex-1 space-y-2.5 overflow-y-auto p-3.5">
        {items.length === 0 && (
          <div className="rounded-xl border border-dashed p-3 text-[11px] leading-relaxed text-slate-500">
            {pillExists
              ? "Say hi to check streaming end to end. Ask \"what time is it?\" to see a tool call."
              : "No usable model yet. Open Settings, add a free-tier key (or enable Offline Mock), then come back."}
          </div>
        )}
        {items.map((i) => <Bubble key={i.id} item={i} />)}
        <div ref={endRef} />
      </div>

      <form onSubmit={submit} className="shrink-0 border-t bg-obsidian/80 p-3">
        <div className="flex items-center gap-2">
          <input
            value={text}
            onChange={(e) => setText(e.target.value)}
            placeholder="Message Conductor…"
            className="flex-1 rounded-xl border bg-slatecard px-3 py-2 text-xs text-slate-100 outline-none placeholder:text-slate-500 focus:border-indigo-500/60"
          />
          {running ? (
            <button type="button" onClick={() => void cancel()} className="rounded-xl bg-rose-500/20 p-2 text-rose-300 transition-colors hover:bg-rose-500 hover:text-white" title="Stop">
              <svg className="h-3.5 w-3.5" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="6" width="12" height="12" rx="2" /></svg>
            </button>
          ) : (
            <button type="submit" className="rounded-xl bg-indigo-500/20 p-2 text-indigo-300 transition-colors hover:bg-indigo-500 hover:text-white" title="Send">
              <svg className="h-3.5 w-3.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><path d="m5 12 7-7 7 7" /><path d="M12 19V5" /></svg>
            </button>
          )}
        </div>
        {/* Router tier pills live with the input they affect. */}
        <div className="mt-2 flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={() => setPicking(true)}
            title={pin ? `Chat is using ${pin.accountLabel} / ${pin.label}. Click to change.` : "Choose a specific model instead of Auto"}
            className={`max-w-[11rem] truncate rounded-lg border px-2.5 py-1 text-[11px] font-semibold ${pin ? "border-cyan-500/40 bg-cyan-500/15 text-cyan-200" : "text-slate-400 hover:text-white"}`}
          >
            {pin ? pin.label : "Model…"}
          </button>
          {pin && <button type="button" onClick={() => void setPin(null, null)} className="rounded-lg px-1.5 py-1 text-[11px] text-slate-500 hover:text-white" title="Back to Auto">✕</button>}
          {MODES.map((m) => (
            <button
              key={m.id}
              type="button"
              onClick={() => setMode(m.id)}
              aria-pressed={!pin && mode === m.id}
              title={pin ? "A model is chosen: these apply again when you go back to Auto, or if it fails over" : `Auto: ${m.label}`}
              className={`rounded-lg px-2.5 py-1 text-[11px] font-semibold ${pin ? "text-slate-600 hover:text-slate-300" : mode === m.id ? "border border-indigo-500/30 bg-indigo-500/20 text-indigo-300" : "text-slate-400 hover:text-white"}`}
            >
              {m.label}
            </button>
          ))}
          <button type="button" onClick={() => void reset()} className="ml-auto text-[10px] text-slate-500 hover:text-slate-200" title="Clear this conversation and its Workbench cards">Clear</button>
        </div>
      </form>
      {picking && <ModelBrowser mode="pin" onClose={() => setPicking(false)} />}
    </section>
  );
}
