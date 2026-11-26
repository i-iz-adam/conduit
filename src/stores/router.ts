import { create } from "zustand";
import { events, ipc, type AutoMode, type RouterState, type Strategy } from "../lib/ipc";
import { useApp } from "./app";
import { useToasts } from "./toasts";
import { fmtDuration } from "../lib/format";

interface RouterStore {
  state: RouterState | null;
  fetchedAt: number;
  loading: boolean;
  mode: AutoMode;
  refresh: () => Promise<void>;
  setMode: (m: AutoMode) => void;
  setStrategy: (s: Strategy) => Promise<void>;
  setAllowPaid: (v: boolean) => Promise<void>;
  simulate429: () => Promise<void>;
  clearCooldowns: () => Promise<void>;
}

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export const useRouter = create<RouterStore>((set, get) => ({
  state: null,
  fetchedAt: Date.now(),
  loading: false,
  mode: "fast",

  refresh: async () => {
    try {
      const state = await ipc.routerState();
      set({ state, fetchedAt: Date.now() });
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  setMode: (mode) => set({ mode }),

  setStrategy: async (s) => {
    try {
      await ipc.routerSetStrategy(s);
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  setAllowPaid: async (v) => {
    try {
      await ipc.routerSetAllowPaid(v);
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  simulate429: async () => {
    try {
      const did = await ipc.routerSimulate429(get().mode, 120);
      if (!did) useToasts.getState().push("No usable model to rate-limit. Add a key or enable Offline Mock first.", "amber");
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  clearCooldowns: async () => {
    try {
      const n = await ipc.routerClearCooldowns();
      useToasts.getState().push(n ? `Cleared ${n} cooldown${n === 1 ? "" : "s"}` : "Nothing was cooling down", "emerald");
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },
}));

/** Subscribes to router events once for the app's lifetime. Returns a cleanup function. */
export async function startRouterEvents(): Promise<() => void> {
  const un = await Promise.all([
    events.onPill((p) => {
      useApp.getState().setPill(p);
      void useRouter.getState().refresh();
    }),
    events.onQuota(() => void useRouter.getState().refresh()),
    events.onFailover((f) => {
      const to = f.to ? `${f.to.account} / ${f.to.model}` : "no fallback available";
      const why = f.reason === "rate_limited" ? "429" : f.reason === "auth" ? "Auth error" : "Error";
      const sim = f.simulated ? " (simulated)" : "";
      useToasts.getState().push(`${why} on ${f.from.account}${sim} → ${to} • cooling ${fmtDuration(f.cooldownSecs)}`, "amber");
    }),
  ]);
  void useRouter.getState().refresh();
  return () => un.forEach((u) => u());
}
