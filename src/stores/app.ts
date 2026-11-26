import { create } from "zustand";
import { open } from "@tauri-apps/plugin-dialog";
import { ipc, type BootstrapPayload, type RouterPill, type Workspace } from "../lib/ipc";
import type { ViewId } from "../views/registry";

interface AppState {
  ready: boolean;
  error: string | null;
  activeView: ViewId;
  info: BootstrapPayload | null;
  workspaces: Workspace[];
  activeWorkspaceId: string | null;

  init: () => Promise<void>;
  setView: (v: ViewId) => void;
  setPill: (p: RouterPill | null) => void;
  selectWorkspace: (id: string) => Promise<void>;
  openFolderAsWorkspace: () => Promise<void>;
}

const msg = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export const useApp = create<AppState>((set, get) => ({
  ready: false,
  error: null,
  activeView: "workbench",
  info: null,
  workspaces: [],
  activeWorkspaceId: null,

  init: async () => {
    try {
      const info = await ipc.bootstrap();
      set({
        ready: true,
        error: null,
        info,
        workspaces: info.workspaces,
        activeWorkspaceId: info.activeWorkspaceId,
      });
    } catch (e) {
      set({ error: msg(e), ready: true });
    }
  },

  setView: (activeView) => set({ activeView }),

  setPill: (routerPill) => set((s) => (s.info ? { info: { ...s.info, routerPill } } : s)),

  selectWorkspace: async (id) => {
    set({ activeWorkspaceId: id });
    try {
      await ipc.setActiveWorkspace(id);
    } catch (e) {
      set({ error: msg(e) });
    }
  },

  openFolderAsWorkspace: async () => {
    try {
      const picked = await open({ directory: true, multiple: false, title: "Open workspace folder" });
      if (typeof picked !== "string") return; // cancelled
      const ws = await ipc.addWorkspace(picked);
      const rest = get().workspaces.filter((w) => w.id !== ws.id);
      set({ workspaces: [ws, ...rest], activeWorkspaceId: ws.id, error: null });
    } catch (e) {
      set({ error: msg(e) });
    }
  },
}));

export const useActiveWorkspace = () =>
  useApp((s) => s.workspaces.find((w) => w.id === s.activeWorkspaceId) ?? null);
