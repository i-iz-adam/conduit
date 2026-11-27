import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface Workspace {
  id: string;
  name: string;
  rootPath: string;
  defaultBranch: string;
  isSelfDev: boolean;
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
  | { type: "approval"; call_id: string; state: "waiting" | "approved" | "denied" | "blocked" }
  | { type: "done"; turns: number; stop: "finished" | "turn_cap" }
  | { type: "error"; message: string }
  | { type: "finished" }
  | { type: "cancelled" };

export interface ChatEventPayload {
  runId: string;
  sessionId: string;
  event: AgentEvent;
}


// ---------------------------------------------------------------- Slice 3: worktrees, diffs, verification, approvals

export interface WorktreeView {
  id: string;
  workspaceId: string;
  issueNumber: number;
  branch: string;
  path: string;
  baseBranch: string;
  baseSha: string;
  createdAt: number;
  exists: boolean;
  clean: boolean;
  changedFiles: number;
  headBranch: string | null;
  /** Selected as the chat's scope (the only place the agent may write). */
  active: boolean;
  dirName: string;
  error: string | null;
}

export interface DiffLine { kind: "add" | "del" | "ctx"; oldNo: number | null; newNo: number | null; text: string; noNewline: boolean }
export interface DiffHunk { header: string; oldStart: number; oldLines: number; newStart: number; newLines: number; section: string; lines: DiffLine[] }
export interface FileDiff {
  path: string;
  oldPath: string | null;
  status: "added" | "modified" | "deleted" | "renamed";
  binary: boolean;
  additions: number;
  deletions: number;
  hunks: DiffHunk[];
  truncated: boolean;
  modeChange: string | null;
}
export interface DiffSet { files: FileDiff[]; additions: number; deletions: number; truncated: boolean }
export interface CommitInfo { sha: string; shortSha: string; branch: string; summary: string }

export interface Diagnostic {
  file: string | null;
  line: number | null;
  column: number | null;
  severity: "error" | "warning";
  code: string | null;
  message: string;
  source: string;
  detail: string | null;
}
export type StepStatus = "passed" | "failed" | "skipped" | "timed_out" | "cancelled" | "error";
export interface StepResult {
  id: string;
  name: string;
  argv: string[];
  cwd: string;
  status: StepStatus;
  exitCode: number | null;
  durationMs: number;
  errors: Diagnostic[];
  errorCount: number;
  warningCount: number;
  tail: string | null;
  note: string | null;
  runId: string | null;
}
export interface VerifyReport { verifyId: string; ok: boolean; steps: StepResult[]; attempt: number; maxRetries: number; exhausted: boolean }

export interface VerifyStepCfg {
  id: string;
  name: string;
  argv: string[];
  cwd: string;
  parser: "cargo" | "cargo_test" | "tsc" | "generic";
  group: string;
  timeoutSecs: number;
  buildOnly: boolean;
  requires: string | null;
}
export interface VerifyConfigView { steps: VerifyStepCfg[]; configured: boolean; maxRetries: number }
export interface RunSummary { runId: string; exitCode: number | null; timedOut: boolean; cancelled: boolean; error: string | null }

export type ToolTier = "auto" | "card" | "deny";
export type ToolCategory = "read" | "file_write" | "terminal" | "git";
export interface PolicyView { fileWrite: ToolTier; terminal: ToolTier; git: ToolTier }

export type ApprovalDetail =
  | { kind: "diff"; path: string; isNew: boolean; additions: number; deletions: number; rows: { k: "add" | "del" | "ctx" | "gap"; t: string }[]; truncated: boolean }
  | { kind: "command"; argv: string[]; display: string; cwd: string; timeoutSecs: number }
  | { kind: "verify"; steps: { name: string; argv: string[]; cwd: string }[]; includeBuild: boolean }
  | { kind: "commit"; branch: string; message: string; files: { code: string; path: string }[] }
  | { kind?: string; [k: string]: unknown };

export interface ApprovalRequest {
  id: string;
  runId: string | null;
  tool: string;
  category: ToolCategory;
  summary: string;
  detail: ApprovalDetail;
  workspaceId: string | null;
  root: string | null;
  createdAt: number;
}

export interface ExecStarted { runId: string; label: string; argv: string[]; cwd: string }
export interface ExecOutput { runId: string; stream: "stdout" | "stderr" | "system"; text: string }
export interface ExecFinished { runId: string; exitCode: number | null; timedOut: boolean; cancelled: boolean; durationMs: number; truncatedBytes: number; error: string | null }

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

  worktreeList: () => invoke<WorktreeView[]>("worktree_list"),
  worktreeCreate: (issueNumber: number, base?: string) => invoke<WorktreeView>("worktree_create", { issueNumber, base }),
  worktreeRemove: (id: string, force: boolean, deleteBranch: boolean) => invoke<void>("worktree_remove", { id, force, deleteBranch }),
  worktreeUse: (id: string | null) => invoke<void>("worktree_use", { id }),
  worktreeDiff: (id: string) => invoke<DiffSet>("worktree_diff", { id }),
  worktreeCommit: (id: string, message: string) => invoke<CommitInfo>("worktree_commit", { id, message }),
  verifyGetConfig: () => invoke<VerifyConfigView>("verify_get_config"),
  verifySetConfig: (steps: VerifyStepCfg[], maxRetries: number) => invoke<VerifyConfigView>("verify_set_config", { steps, maxRetries }),
  verifyResetConfig: () => invoke<VerifyConfigView>("verify_reset_config"),
  verifyRun: (id: string, includeBuild: boolean) => invoke<VerifyReport>("verify_run", { id, includeBuild }),
  execInstallDeps: (id: string) => invoke<RunSummary>("exec_install_deps", { id }),
  execCancel: (runId: string) => invoke<boolean>("exec_cancel", { runId }),
  approvalRespond: (id: string, approve: boolean, reason?: string) => invoke<boolean>("approval_respond", { id, approve, reason }),
  approvalList: () => invoke<ApprovalRequest[]>("approval_list"),
  policyGet: () => invoke<PolicyView>("policy_get"),
  policySet: (category: ToolCategory, tier: ToolTier) => invoke<PolicyView>("policy_set", { category, tier }),
  auditRecent: (limit?: number) => invoke<AuditEntry[]>("audit_recent", { limit }),
};

export const events = {
  onPill: (cb: (p: RouterPill | null) => void): Promise<UnlistenFn> => listen<RouterPill | null>("router:pill", (e) => cb(e.payload)),
  onFailover: (cb: (e: FailoverEvent) => void): Promise<UnlistenFn> => listen<FailoverEvent>("router:failover", (e) => cb(e.payload)),
  onQuota: (cb: () => void): Promise<UnlistenFn> => listen("router:quota", () => cb()),
  onExecStarted: (cb: (e: ExecStarted) => void): Promise<UnlistenFn> => listen<ExecStarted>("exec:started", (e) => cb(e.payload)),
  onExecOutput: (cb: (e: ExecOutput) => void): Promise<UnlistenFn> => listen<ExecOutput>("exec:output", (e) => cb(e.payload)),
  onExecFinished: (cb: (e: ExecFinished) => void): Promise<UnlistenFn> => listen<ExecFinished>("exec:finished", (e) => cb(e.payload)),
  onApprovalRequest: (cb: (e: ApprovalRequest) => void): Promise<UnlistenFn> => listen<ApprovalRequest>("approval:request", (e) => cb(e.payload)),
  onApprovalResolved: (cb: (e: { id: string; outcome: string }) => void): Promise<UnlistenFn> => listen<{ id: string; outcome: string }>("approval:resolved", (e) => cb(e.payload)),
  onVerifyStarted: (cb: (e: { verifyId: string; steps: { id: string; name: string }[] }) => void): Promise<UnlistenFn> => listen("verify:started", (e) => cb(e.payload as never)),
  onVerifyStep: (cb: (e: { verifyId: string; step: StepResult }) => void): Promise<UnlistenFn> => listen("verify:step", (e) => cb(e.payload as never)),
  onVerifyFinished: (cb: (e: { report: VerifyReport }) => void): Promise<UnlistenFn> => listen("verify:finished", (e) => cb(e.payload as never)),
  onChat: (cb: (e: ChatEventPayload) => void): Promise<UnlistenFn> => listen<ChatEventPayload>("chat:event", (e) => cb(e.payload)),
};
