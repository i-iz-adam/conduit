import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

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
  /** Account label, e.g. "Groq Free". */
  account?: string;
  modelId?: string;
  /** Models currently in a 429 cooldown. */
  cooling?: number;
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

export type Tier = "free" | "subscription" | "local" | "paid";
export type ProviderKind = "gemini" | "anthropic" | "openai" | "openai_compat" | "ollama";
export type AutoMode = "fast" | "coding" | "reasoning";
export type Strategy = "free_first" | "quality_first";
export type WindowType = "rpm" | "rpd" | "tpm" | "5h_window" | "unlimited";
export type ModelStatus = "active" | "ready" | "cooldown" | "capped" | "nokey" | "disabled";

export interface AccountView {
  id: string;
  kind: string;
  label: string;
  tier: Tier;
  baseUrl: string | null;
  isCustom: boolean;
  seeded: boolean;
  enabled: boolean;
  needsKey: boolean;
  /** Whether a key is stored. The key itself never reaches the WebView. */
  hasKey: boolean;
  notes: string;
}

export interface ModelView {
  id: string;
  modelId: string;
  displayName: string;
  enabled: boolean;
  roles: string[];
  priority: number;
  quality: number;
  verified: boolean;
  sourceNote: string;
  windowType: WindowType;
  used: number;
  limit: number;
  usedPct: number;
  resetIn: number | null;
  cooldownIn: number | null;
  rpmLimit: number;
  minuteRequests: number;
  tpmLimit: number;
  minuteTokens: number;
  status: ModelStatus;
}

export interface ProviderView {
  account: AccountView;
  models: ModelView[];
}

export interface AuditEntry {
  id: number;
  ts: number;
  actor: string;
  action: string;
  status: string;
}

export interface RouterState {
  strategy: Strategy;
  allowPaid: boolean;
  providers: ProviderView[];
  pill: RouterPill | null;
  audit: AuditEntry[];
  now: number;
}

export interface TestReport {
  ok: boolean;
  message: string;
  models: string[];
}

export interface NewModelInput {
  modelId: string;
  displayName?: string;
  windowType: WindowType;
  limit: number;
  rpmLimit?: number;
  tpmLimit?: number;
  roles?: string[];
  quality?: number;
  context?: number;
}

export interface NewProviderInput {
  kind: ProviderKind;
  label: string;
  tier: Tier;
  baseUrl?: string;
  apiKey?: string;
  models: NewModelInput[];
}

export interface FailoverEvent {
  reason: "rate_limited" | "auth" | "error";
  message: string;
  simulated: boolean;
  cooldownSecs: number;
  cooldownUntil: number;
  from: { account: string; model: string; modelRowId: string };
  to: { account: string; model: string; modelRowId: string } | null;
}

export interface VaultStatus {
  backend: string;
  ok: boolean;
  message: string;
}

export type AgentEvent =
  | { type: "turn_start"; turn: number }
  | { type: "delta"; text: string }
  | { type: "model"; model: string; failovers: number }
  | { type: "tool_call"; id: string; name: string; arguments: unknown }
  | { type: "tool_result"; id: string; name: string; ok: boolean; output: string }
  | { type: "done"; turns: number; stop: "finished" | "turn_cap" }
  | { type: "error"; message: string }
  | { type: "finished" }
  | { type: "cancelled" };

export interface ChatEventPayload {
  runId: string;
  sessionId: string;
  event: AgentEvent;
}

export const ipc = {
  bootstrap: () => invoke<BootstrapPayload>("bootstrap"),
  addWorkspace: (rootPath: string) => invoke<Workspace>("add_workspace", { rootPath }),
  setActiveWorkspace: (id: string) => invoke<void>("set_active_workspace", { id }),

  routerState: () => invoke<RouterState>("router_state"),
  providerAdd: (input: NewProviderInput) => invoke<string>("provider_add", { input }),
  providerSetKey: (accountId: string, apiKey: string) => invoke<void>("provider_set_key", { accountId, apiKey }),
  providerClearKey: (accountId: string) => invoke<void>("provider_clear_key", { accountId }),
  providerTest: (accountId: string) => invoke<TestReport>("provider_test", { accountId }),
  providerSetEnabled: (accountId: string, enabled: boolean) => invoke<void>("provider_set_enabled", { accountId, enabled }),
  providerDelete: (accountId: string) => invoke<void>("provider_delete", { accountId }),
  modelSetEnabled: (modelId: string, enabled: boolean) => invoke<void>("model_set_enabled", { modelId, enabled }),
  modelSetLimits: (modelId: string, windowType: WindowType, limit: number, rpmLimit: number, tpmLimit: number) =>
    invoke<void>("model_set_limits", { modelId, windowType, limit, rpmLimit, tpmLimit }),
  modelDelete: (modelId: string) => invoke<void>("model_delete", { modelId }),
  routerSetStrategy: (strategy: Strategy) => invoke<void>("router_set_strategy", { strategy }),
  routerSetAllowPaid: (allow: boolean) => invoke<void>("router_set_allow_paid", { allow }),
  routerSimulate429: (mode?: AutoMode, cooldownSecs?: number) => invoke<boolean>("router_simulate_429", { mode, cooldownSecs }),
  routerClearCooldowns: () => invoke<number>("router_clear_cooldowns"),
  vaultStatus: () => invoke<VaultStatus>("vault_status"),
  chatSend: (sessionId: string, text: string, mode: AutoMode) => invoke<string>("chat_send", { sessionId, text, mode }),
  chatCancel: (runId: string) => invoke<void>("chat_cancel", { runId }),
  chatReset: (sessionId: string) => invoke<void>("chat_reset", { sessionId }),
};

export const events = {
  onPill: (cb: (p: RouterPill | null) => void): Promise<UnlistenFn> => listen<RouterPill | null>("router:pill", (e) => cb(e.payload)),
  onFailover: (cb: (e: FailoverEvent) => void): Promise<UnlistenFn> => listen<FailoverEvent>("router:failover", (e) => cb(e.payload)),
  onQuota: (cb: () => void): Promise<UnlistenFn> => listen("router:quota", () => cb()),
  onChat: (cb: (e: ChatEventPayload) => void): Promise<UnlistenFn> => listen<ChatEventPayload>("chat:event", (e) => cb(e.payload)),
};
