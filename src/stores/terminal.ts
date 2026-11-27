import { create } from "zustand";
import { events, ipc } from "../lib/ipc";

export type RunState = "running" | "ok" | "failed" | "timeout" | "cancelled" | "error";

export interface TermRun {
  runId: string;
  label: string;
  cwd: string;
  text: string;
  state: RunState;
  exitCode: number | null;
  durationMs: number | null;
  truncated: boolean;
  startedAt: number;
}

const MAX_RUNS = 14;
const MAX_CHARS = 200_000;

interface TerminalStore {
  runs: TermRun[];
  cancel: (runId: string) => Promise<void>;
  clear: () => void;
}

export const useTerminal = create<TerminalStore>((set) => ({
  runs: [],
  cancel: async (runId) => { await ipc.execCancel(runId).catch(() => undefined); },
  clear: () => set((s) => ({ runs: s.runs.filter((r) => r.state === "running") })),
}));

const patch = (runId: string, f: (r: TermRun) => TermRun) =>
  useTerminal.setState((s) => ({ runs: s.runs.map((r) => (r.runId === runId ? f(r) : r)) }));

export async function startTerminalEvents(): Promise<() => void> {
  const un = await Promise.all([
    events.onExecStarted((e) =>
      useTerminal.setState((s) => ({
        runs: [...s.runs, { runId: e.runId, label: e.label, cwd: e.cwd, text: "", state: "running" as RunState, exitCode: null, durationMs: null, truncated: false, startedAt: Date.now() }].slice(-MAX_RUNS),
      })),
    ),
    events.onExecOutput((e) =>
      patch(e.runId, (r) => {
        const text = r.text + e.text;
        return text.length > MAX_CHARS ? { ...r, text: text.slice(text.length - MAX_CHARS), truncated: true } : { ...r, text };
      }),
    ),
    events.onExecFinished((e) =>
      patch(e.runId, (r) => ({
        ...r,
        exitCode: e.exitCode,
        durationMs: e.durationMs,
        text: e.error ? `${r.text}${e.error}\n` : r.text,
        state: e.error ? "error" : e.cancelled ? "cancelled" : e.timedOut ? "timeout" : e.exitCode === 0 ? "ok" : "failed",
      })),
    ),
  ]);
  return () => un.forEach((f) => f());
}
