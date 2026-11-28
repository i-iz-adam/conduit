import { create } from "zustand";
import { events, ipc } from "../lib/ipc";
import type { AgentEvent, AutoMode } from "../lib/ipc";
import { useToasts } from "./toasts";

export type ChatItem =
  | { id: number; kind: "user"; text: string }
  | { id: number; kind: "assistant"; text: string; streaming: boolean; model?: string; failovers?: number }
  | { id: number; kind: "tool"; callId: string; name: string; args: string; status: "running" | "ok" | "error"; output?: string; approval?: "waiting" | "approved" | "denied" | "blocked" }
  | { id: number; kind: "error"; text: string }
  | { id: number; kind: "note"; text: string };

/** The one conversation (and card DAG) the Workbench shows. */
export const SESSION = "workbench";
let seq = 1;

interface ChatStore {
  items: ChatItem[];
  running: boolean;
  runId: string | null;
  send: (text: string, mode: AutoMode) => Promise<void>;
  cancel: () => Promise<void>;
  reset: () => Promise<void>;
  apply: (ev: AgentEvent) => void;
}

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

function lastAssistantStreaming(items: ChatItem[]) {
  const last = items[items.length - 1];
  return last && last.kind === "assistant" && last.streaming ? last : null;
}

export const useChat = create<ChatStore>((set, get) => ({
  items: [],
  running: false,
  runId: null,

  send: async (text, mode) => {
    const t = text.trim();
    if (!t || get().running) return;
    set((s) => ({ items: [...s.items, { id: seq++, kind: "user", text: t }], running: true }));
    try {
      const runId = await ipc.chatSend(SESSION, t, mode);
      // Events may already have arrived; only keep the id if the run is still going.
      set((s) => (s.running ? { runId } : s));
    } catch (e) {
      set((s) => ({ items: [...s.items, { id: seq++, kind: "error", text: err(e) }], running: false }));
    }
  },

  cancel: async () => {
    const id = get().runId;
    if (id) await ipc.chatCancel(id).catch(() => undefined);
  },

  reset: async () => {
    await ipc.chatReset(SESSION).catch(() => undefined);
    set({ items: [], running: false, runId: null });
  },

  apply: (ev) =>
    set((s) => {
      const items = [...s.items];
      const streaming = lastAssistantStreaming(items);
      const closeStream = () => {
        const a = lastAssistantStreaming(items);
        if (a) items[items.indexOf(a)] = { ...a, streaming: false };
      };
      switch (ev.type) {
        case "turn_start":
          closeStream();
          return { items };
        case "delta":
          if (streaming) items[items.indexOf(streaming)] = { ...streaming, text: streaming.text + ev.text };
          else items.push({ id: seq++, kind: "assistant", text: ev.text, streaming: true });
          return { items };
        case "model": {
          // Attach the serving model to the newest assistant bubble, if this turn produced text.
          const last = [...items].reverse().find((i) => i.kind === "assistant");
          if (last && last.kind === "assistant" && last.model === undefined) {
            items[items.indexOf(last)] = { ...last, model: ev.model, failovers: ev.failovers };
          }
          return { items };
        }
        case "tool_call":
          closeStream();
          items.push({ id: seq++, kind: "tool", callId: ev.id, name: ev.name, args: JSON.stringify(ev.arguments), status: "running" });
          return { items };
        case "tool_result": {
          const i = items.findIndex((x) => x.kind === "tool" && x.callId === ev.id);
          if (i >= 0) {
            const t = items[i];
            if (t.kind === "tool") items[i] = { ...t, status: ev.ok ? "ok" : "error", output: ev.output };
          }
          return { items };
        }
        case "approval": {
          const i = items.findIndex((x) => x.kind === "tool" && x.callId === ev.call_id);
          if (i >= 0) {
            const t = items[i];
            if (t.kind === "tool") items[i] = { ...t, approval: ev.state };
          }
          return { items };
        }
        case "error":
          closeStream();
          items.push({ id: seq++, kind: "error", text: ev.message });
          return { items };
        case "done":
          closeStream();
          return { items, running: false, runId: null };
        case "cancelled":
          closeStream();
          items.push({ id: seq++, kind: "note", text: "Stopped." });
          return { items, running: false, runId: null };
        case "finished":
          closeStream();
          return { items, running: false, runId: null };
      }
    }),
}));

export async function startChatEvents(): Promise<() => void> {
  const un = await events.onChat((p) => {
    if (p.sessionId === SESSION) useChat.getState().apply(p.event);
  });
  return un;
}

export const notifyChatError = (m: string) => useToasts.getState().push(m, "rose");
