import { create } from "zustand";
import { events, ipc, type ConnectorInstance, type ConnectorsState, type RepoView } from "../lib/ipc";
import { useToasts } from "./toasts";

interface ConnectorsStore {
  instances: ConnectorInstance[];
  workspaceId: string | null;
  repo: RepoView | null;
  repoNote: string | null;
  loaded: boolean;
  refresh: () => Promise<void>;
  byId: (id: string | null) => ConnectorInstance | undefined;
}

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export const useConnectors = create<ConnectorsStore>((set, get) => ({
  instances: [],
  workspaceId: null,
  repo: null,
  repoNote: null,
  loaded: false,
  refresh: async () => {
    try {
      const s: ConnectorsState = await ipc.connectorsList();
      set({ instances: s.instances, workspaceId: s.workspaceId, repo: s.repo, repoNote: s.repoNote, loaded: true });
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },
  byId: (id) => (id ? get().instances.find((i) => i.id === id) : undefined),
}));

/** Loads once and refreshes whenever Rust says connections changed (add, test, bind, a 401 seen by a tool...). */
export async function startConnectorEvents(): Promise<() => void> {
  void useConnectors.getState().refresh();
  const un = await events.onConnectorsChanged(() => void useConnectors.getState().refresh());
  return un;
}

export { err as connectorErr };
