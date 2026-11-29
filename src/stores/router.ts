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
  /** Chat uses exactly this model (null = back to Auto). */
  setPin: (accountId: string | null, modelId: string | null) => Promise<void>;
  setFallbackModel: (accountId: string | null, modelId: string | null) => Promise<void>;
  setPinFallback: (on: boolean) => Promise<void>;
  setPinPipeline: (on: boolean) => Promise<void>;
  /** Bumps whenever a provider's model list changes, so open pickers reload. */
  catalogTick: number;
  simulate429: () => Promise<void>;
  clearCooldowns: () => Promise<void>;
}

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export const useRouter = create<RouterStore>((set, get) => ({
  state: null,
  fetchedAt: Date.now(),
  loading: false,
  mode: "fast",
  catalogTick: 0,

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

  setPin: async (accountId, modelId) => {
    try {
      await ipc.routerSetPin(accountId, modelId);
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  setFallbackModel: async (accountId, modelId) => {
    try {
      await ipc.routerSetFallbackModel(accountId, modelId);
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  setPinFallback: async (on) => {
    try {
      await ipc.routerSetPinFallback(on);
      await get().refresh();
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },

  setPinPipeline: async (on) => {
    try {
      await ipc.routerSetPinPipeline(on);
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
    events.onModels((m) => {
      useRouter.setState((s) => ({ catalogTick: s.catalogTick + 1 }));
      void useRouter.getState().refresh();
      if (!m.ok && m.error) useToasts.getState().push(`Model list failed: ${m.error}`, "amber");
    }),
    events.onFallback((f) => useToasts.getState().push(`Free options exhausted: using fallback ${f.account} / ${f.model}`, "amber")),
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
