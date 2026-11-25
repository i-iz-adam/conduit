import { invoke } from "@tauri-apps/api/core";

export interface Workspace {
  id: string;
  name: string;
  rootPath: string;
  defaultBranch: string;
  isSelfDev: boolean;
  verifyCmd: string;
  stack: string[];
  lastOpenedAt: number;
}

export interface RouterPill {
  label: string;
  tier: "free" | "subscription" | "local" | "paid";
  windowType: string;
  used: number;
  limit: number;
}

export interface DbInfo {
  sqliteVersion: string;
  fts5: boolean;
  trigram: boolean;
  journalMode: string;
  schemaVersion: number;
}

export interface BootstrapPayload {
  version: string;
  profile: string;
  dataDir: string;
  db: DbInfo;
  workspaces: Workspace[];
  activeWorkspaceId: string | null;
  routerPill: RouterPill | null;
}

export const ipc = {
  bootstrap: () => invoke<BootstrapPayload>("bootstrap"),
  addWorkspace: (rootPath: string) => invoke<Workspace>("add_workspace", { rootPath }),
  setActiveWorkspace: (id: string) => invoke<void>("set_active_workspace", { id }),
};
