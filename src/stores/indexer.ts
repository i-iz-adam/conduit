import { create } from "zustand";
import { events, ipc } from "../lib/ipc";
import type { IndexScope, IndexSearchResult, IndexStatusView } from "../lib/ipc";
import { useToasts } from "./toasts";

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

interface IndexerStore {
  view: IndexStatusView | null;
  scope: IndexScope;
  query: string;
  result: IndexSearchResult | null;
  searching: boolean;
  error: string | null;
  progress: { done: number; total: number; phase: string } | null;

  init: () => Promise<void>;
  refresh: () => Promise<void>;
  setScope: (s: IndexScope) => Promise<void>;
  rebuild: () => Promise<void>;
  cancel: () => Promise<void>;
  search: (q: string) => Promise<void>;
  togglePin: (path: string, symbol: string, pinned: boolean) => Promise<void>;
  saveIgnores: (exclude: string[], include: string[]) => Promise<void>;
}

let started = false;
let timer: ReturnType<typeof setTimeout> | undefined;

export const useIndexer = create<IndexerStore>((set, get) => ({
  view: null,
  scope: "main",
  query: "",
  result: null,
  searching: false,
  error: null,
  progress: null,

  init: async () => {
    if (!started) {
      started = true;
      const refreshSoon = () => { clearTimeout(timer); timer = setTimeout(() => void get().refresh(), 150); };
      await events.onIndexProgress((p) => { if (p.scope.startsWith("wt:") === (get().scope === "worktree")) set({ progress: { done: p.done, total: p.total, phase: p.phase } }); });
      await events.onIndexDone(() => { set({ progress: null }); refreshSoon(); if (get().query) void get().search(get().query); });
      await events.onIndexChanged(() => { refreshSoon(); });
      await events.onIndexWatcher(refreshSoon);
      await events.onIndexStack(refreshSoon);
    }
    await get().refresh();
  },

  refresh: async () => {
    try {
      let v = await ipc.indexStatus(get().scope);
      set({ view: v, error: null });
      if (!v.worktree && get().scope === "worktree") { set({ scope: "main" }); v = await ipc.indexStatus("main"); set({ view: v }); }
    } catch (e) {
      set({ view: null, error: err(e) });
    }
  },

  setScope: async (scope) => { set({ scope, result: null }); await get().refresh(); if (get().query) await get().search(get().query); },

  rebuild: async () => {
    try {
      const started = await ipc.indexRebuild(get().scope);
      if (!started) useToasts.getState().push("Indexing is already running for this scope", "indigo");
      await get().refresh();
    } catch (e) { useToasts.getState().push(err(e), "rose"); }
  },

  cancel: async () => { try { await ipc.indexCancel(get().scope); } catch (e) { useToasts.getState().push(err(e), "rose"); } },

  search: async (q) => {
    set({ query: q });
    if (!q.trim()) { set({ result: null, searching: false }); return; }
    set({ searching: true });
    try {
      const result = await ipc.indexSearch(q, get().scope);
      if (get().query === q) set({ result, searching: false, error: null });
    } catch (e) { set({ searching: false, error: err(e) }); }
  },

  togglePin: async (path, symbol, pinned) => {
    try {
      if (pinned) await ipc.indexUnpin(path, symbol || null); else await ipc.indexPin(path, symbol || null);
      await get().search(get().query);
      await get().refresh();
    } catch (e) { useToasts.getState().push(err(e), "rose"); }
  },

  saveIgnores: async (exclude, include) => {
    try { await ipc.indexSetIgnores(exclude, include); await get().refresh(); } catch (e) { useToasts.getState().push(err(e), "rose"); }
  },
}));
