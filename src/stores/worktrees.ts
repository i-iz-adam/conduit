import { create } from "zustand";
import { events, ipc } from "../lib/ipc";
import type { DiffSet, StepResult, VerifyConfigView, VerifyReport, WorktreeView } from "../lib/ipc";
import { useToasts } from "./toasts";

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export interface LiveStep { id: string; name: string; result: StepResult | null }

interface WorktreeStore {
  worktrees: WorktreeView[];
  loading: boolean;
  /** The worktree whose diff/verification the Director view is showing. */
  selectedId: string | null;
  diff: DiffSet | null;
  diffLoading: boolean;
  diffError: string | null;
  verifying: boolean;
  liveSteps: LiveStep[];
  report: VerifyReport | null;
  config: VerifyConfigView | null;

  refresh: () => Promise<void>;
  select: (id: string | null) => Promise<void>;
  create: (issue: number, base?: string) => Promise<void>;
  remove: (id: string, force: boolean, deleteBranch: boolean) => Promise<void>;
  useInChat: (id: string | null) => Promise<void>;
  loadDiff: () => Promise<void>;
  commit: (message: string) => Promise<boolean>;
  runVerify: (includeBuild: boolean) => Promise<void>;
  installDeps: () => Promise<void>;
  loadConfig: () => Promise<void>;
}

export const useWorktrees = create<WorktreeStore>((set, get) => ({
  worktrees: [],
  loading: false,
  selectedId: null,
  diff: null,
  diffLoading: false,
  diffError: null,
  verifying: false,
  liveSteps: [],
  report: null,
  config: null,

  refresh: async () => {
    set({ loading: true });
    try {
      const list = await ipc.worktreeList();
      const sel = get().selectedId;
      const keep = sel && list.some((w) => w.id === sel) ? sel : (list.find((w) => w.active)?.id ?? list[0]?.id ?? null);
      set({ worktrees: list, loading: false, selectedId: keep });
      if (keep !== sel) void get().loadDiff();
    } catch (e) {
      set({ loading: false, worktrees: [] });
      // "open a workspace first" is expected before a folder is chosen; stay quiet.
      if (!/open a workspace/.test(err(e))) useToasts.getState().push(err(e), "rose");
    }
  },

  select: async (id) => {
    set({ selectedId: id, diff: null, report: null, liveSteps: [], diffError: null });
    if (id) await get().loadDiff();
  },

  create: async (issue, base) => {
    try {
      const w = await ipc.worktreeCreate(issue, base);
      useToasts.getState().push(`Worktree ready: ${w.dirName} on ${w.branch}`, "emerald");
      set({ selectedId: w.id, diff: null, report: null, liveSteps: [] });
      await get().refresh();
      await get().loadDiff();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  remove: async (id, force, deleteBranch) => {
    try {
      await ipc.worktreeRemove(id, force, deleteBranch);
      useToasts.getState().push("Worktree removed", "emerald");
      if (get().selectedId === id) set({ selectedId: null, diff: null, report: null });
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  useInChat: async (id) => {
    try {
      await ipc.worktreeUse(id);
      useToasts.getState().push(id ? "Chat is now scoped to this worktree" : "Chat is read-only on the main folder", "indigo");
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  loadDiff: async () => {
    const id = get().selectedId;
    if (!id) return;
    set({ diffLoading: true, diffError: null });
    try {
      const diff = await ipc.worktreeDiff(id);
      if (get().selectedId === id) set({ diff, diffLoading: false });
    } catch (e) {
      set({ diffLoading: false, diffError: err(e) });
    }
  },

  commit: async (message) => {
    const id = get().selectedId;
    if (!id) return false;
    try {
      const c = await ipc.worktreeCommit(id, message);
      useToasts.getState().push(`Committed ${c.shortSha} on ${c.branch}`, "emerald");
      await get().refresh();
      await get().loadDiff();
      return true;
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
      return false;
    }
  },

  runVerify: async (includeBuild) => {
    const id = get().selectedId;
    if (!id || get().verifying) return;
    set({ verifying: true, report: null, liveSteps: [] });
    try {
      const report = await ipc.verifyRun(id, includeBuild);
      set({ report });
      useToasts.getState().push(report.ok ? "Verification passed" : "Verification failed", report.ok ? "emerald" : "rose");
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    } finally {
      set({ verifying: false });
    }
  },

  installDeps: async () => {
    const id = get().selectedId;
    if (!id) return;
    try {
      const r = await ipc.execInstallDeps(id);
      useToasts.getState().push(r.exitCode === 0 ? "Dependencies installed" : r.error ?? "pnpm install failed", r.exitCode === 0 ? "emerald" : "rose");
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  loadConfig: async () => {
    try { set({ config: await ipc.verifyGetConfig() }); } catch { /* no workspace yet */ }
  },
}));

export async function startWorktreeEvents(): Promise<() => void> {
  const un = await Promise.all([
    events.onVerifyStarted((e) => useWorktrees.setState({ liveSteps: e.steps.map((s) => ({ ...s, result: null })) })),
    events.onVerifyStep((e) =>
      useWorktrees.setState((s) => ({ liveSteps: s.liveSteps.map((l) => (l.id === e.step.id ? { ...l, result: e.step } : l)) })),
    ),
    events.onVerifyFinished((e) => useWorktrees.setState({ report: e.report })),
  ]);
  return () => un.forEach((f) => f());
}
