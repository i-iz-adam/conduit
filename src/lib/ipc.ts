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
export type ModelStatus = "active" | "ready" | "cooldown" | "capped" | "nokey" | "disabled" | "unavailable";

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
  /** What the live model cache holds (fetchedAt 0 = never fetched). */
  catalog: { count: number; fetchedAt: number; error: string };
}

export interface AuditEntry {
  id: number;
  ts: number;
  actor: string;
  action: string;
  status: string;
}

/** A model the person chose by hand: the pin (chat uses exactly this) or the Auto fallback. */
export interface ChosenView {
  accountId: string;
  modelId: string;
  label: string;
  accountLabel: string;
  status: "ready" | "cooldown" | "nokey" | "disabled" | "unavailable" | "removed";
}

export interface Preset {
  id: string;
  label: string;
  kind: ProviderKind;
  baseUrl: string | null;
  tier: Tier;
  needsKey: boolean;
  keyHint: string;
  signup: string;
  note: string;
}

export interface RefreshReport {
  accountId: string;
  ok: boolean;
  cached: boolean;
  count: number;
  adopted: number;
  retired: number;
  error: string | null;
}

export interface CatalogEntry {
  modelId: string;
  displayName: string;
  context: number;
  tools: boolean | null;
  vision: boolean | null;
  free: boolean | null;
  chat: boolean;
  quality: number;
  roles: string[];
  inAuto: boolean;
  rowId: string | null;
  pinned: boolean;
  fallback: boolean;
}

export interface CatalogView {
  accountId: string;
  fetchedAt: number;
  attemptedAt: number;
  error: string;
  stale: boolean;
  total: number;
  models: CatalogEntry[];
}

export interface RouterState {
  strategy: Strategy;
  allowPaid: boolean;
  pin: ChosenView | null;
  pinFallback: boolean;
  pinPipeline: boolean;
  /** Used when every Auto option failed or is exhausted (for example a cheap paid model). */
  fallback: ChosenView | null;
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
  /** Optional: models normally arrive from the provider's live list. */
  models?: NewModelInput[];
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

// ---------------------------------------------------------------- connectors (Slice 5)
export type ColorTag = "indigo" | "emerald" | "amber" | "rose" | "cyan" | "violet";
export type ConnectorStatus = "connected" | "error" | "rate_limited" | "disconnected";
export interface RateLimit { limit: number; remaining: number; resetAt: number }
export interface InstanceHealth { scopes?: string[]; tokenExpiresAt?: string | null; rate?: RateLimit | null; latencyMs?: number }
export interface ConnectorBinding { workspaceId: string; instanceId: string; isDefault: boolean; enabled: boolean }
export interface ConnectorInstance {
  id: string;
  connectorType: string;
  alias: string;
  label: string;
  colorTag: ColorTag;
  authMethod: string;
  config: { apiBase?: string };
  status: ConnectorStatus;
  identity: string;
  health: InstanceHealth;
  lastCheckedAt: number | null;
  lastError: string;
  createdAt: number;
  hasKey: boolean;
  apiBase: string;
  bindings: ConnectorBinding[];
}
export interface RepoView { slug: string; manual: boolean }
export interface ConnectorsState { instances: ConnectorInstance[]; workspaceId: string | null; repo: RepoView | null; repoNote: string | null }
export interface AddGithubArgs { alias: string; label: string; colorTag: ColorTag; token: string; apiBase?: string; bindActive: boolean; makeDefault: boolean }
export interface IssueSummary { number: number; title: string; state: string; labels: string[]; assignees: string[]; author: string; comments: number; url: string; createdAt: string; updatedAt: string }

// ---- Slice 6: issue-to-PR runs, autopilot, issue memory, preview build, PR card
export type RunPhase = "queued" | "preparing" | "implementing" | "verifying" | "committing" | "pushing" | "opening_pr" | "addressing" | "done" | "merged" | "attention" | "failed" | "cancelled" | "interrupted";
export interface IssueRun {
  id: string; workspaceId: string; issueNumber: number; instanceId: string | null; trigger: string; phase: RunPhase; detail: string; title: string;
  branch: string; worktreeId: string | null; headSha: string; prNumber: number | null; prUrl: string; attempts: number; turns: number; rounds: number;
  log: { ts: number; msg: string }[]; createdAt: number; updatedAt: number;
}
export interface AutopilotConfig { enabled: boolean; intervalSecs: number; instance: string | null; label: string }
export interface PollReport { workspaceId: string; at: number; found: number; started: number[]; known: number; error: string | null }
export interface AutopilotView { config: AutopilotConfig; last: PollReport | null; terminalIsAuto: boolean; fileWriteIsAuto: boolean }
export interface SyncReport { listed: number; fetched: number; removed: number; unchanged: number; deferred: number; indexedTotal: number }
export interface IssueMeta { number: number; instanceId: string; title: string; state: string; labels: string[]; author: string; url: string; updatedAt: string; pinned: boolean }
export interface IssueHit { number: number; title: string; state: string; labels: string[]; url: string; updatedAt: string; pinned: boolean; score: number; snippet: string }
export interface PreviewInfo { running: boolean; worktreeId: string | null; runId: string | null; startedAt: number | null; stage: string; message: string }
export interface PatchLine { kind: "ctx" | "add" | "del"; oldNo: number | null; newNo: number | null; text: string }
export interface PatchHunk { header: string; lines: PatchLine[] }
export interface PrFileView { filename: string; status: string; additions: number; deletions: number; hunks: PatchHunk[]; patchOmitted: boolean }
export interface PrCheckRun { name: string; status: string; conclusion: string | null; url: string }
export interface PrDetail {
  number: number; title: string; state: string; draft: boolean; merged: boolean; mergeable: boolean | null; mergeableState: string;
  headRef: string; headSha: string; baseRef: string; author: string; body: string; url: string; additions: number; deletions: number; changedFiles: number;
  filesTruncated: boolean; checks: { state: string; runs: PrCheckRun[] };
  reviewComments: { author: string; path: string; line: number | null; body: string; url: string }[];
  reviews: { author: string; state: string; body: string }[];
}
export interface PrView { repo: string; pr: PrDetail; files: PrFileView[]; run: IssueRun | null; runActive: boolean; worktreeId: string | null; preview: PreviewInfo }
export interface InlineDraft { path: string; line: number; body: string }

export type ToolTier = "auto" | "card" | "deny";
export type ToolCategory = "read" | "file_write" | "terminal" | "git" | "github";
export interface PolicyView { fileWrite: ToolTier; terminal: ToolTier; git: ToolTier; github: ToolTier }

export type ApprovalDetail =
  | { kind: "diff"; path: string; isNew: boolean; additions: number; deletions: number; rows: { k: "add" | "del" | "ctx" | "gap"; t: string }[]; truncated: boolean }
  | { kind: "command"; argv: string[]; display: string; cwd: string; timeoutSecs: number }
  | { kind: "verify"; steps: { name: string; argv: string[]; cwd: string }[]; includeBuild: boolean }
  | { kind: "commit"; branch: string; message: string; files: { code: string; path: string }[] }
  | { kind: "github"; action: "comment"; repo: string; number: number; body: string; instance: { alias: string; colorTag: ColorTag; identity: string } }
  | { kind: "github_action"; action: "push" | "open_pr" | "review" | "merge" | "ready"; title: string; repo: string; number?: number; lines: string[]; body?: string; comments?: { path: string; line: number; body: string }[]; danger?: boolean; instance: { alias: string; colorTag: ColorTag; identity: string } }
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


// ---- Slice 4: code indexer
export interface IndexProject { dir: string; kind: string; name: string | null; manager: string | null; scripts: string[]; typescript: boolean; members: string[]; tags: string[] }
export interface StackInfo { stacks: string[]; tags: string[]; projects: IndexProject[]; monorepo: boolean }
export interface LangCount { language: string; files: number; chunks: number }
export interface IndexRunStats { filesSeen: number; filesIndexed: number; filesUnchanged: number; filesTouched: number; filesRemoved: number; chunksWritten: number; bytesRead: number; locked: number; skipped: Record<string, number>; durationMs: number; cancelled: boolean; truncated: boolean }
export interface IndexStatus {
  scope: string; workspaceId: string; label: string; root: string;
  totals: { files: number; chunks: number; bytes: number; languages: LangCount[]; pins: number };
  lastRun: { finishedAt: number; durationMs: number; status: string; message: string; stats: IndexRunStats | null } | null;
  job: { mode: "sync" | "rebuild"; phase: string; done: number; total: number; current: string } | null;
  watcher: { state: string; message: string };
  needsRebuild: boolean;
  stack: StackInfo;
  ignores: { exclude: string[]; include: string[]; builtin: string[] };
}
export interface IndexStatusView { status: IndexStatus; worktree: string | null }
export interface SnippetSeg { text: string; hit: boolean }
export interface SnippetLine { no: number; hit: boolean; segments: SnippetSeg[] }
export interface IndexHit { chunkId: number; path: string; startLine: number; endLine: number; symbol: string; language: string; kind: "code" | "doc" | "path"; score: number; bm25: number; pinned: boolean; snippet: SnippetLine[] }
export interface IndexSearchResult { hits: IndexHit[]; tookMs: number; candidates: number; note: string | null }
export type IndexScope = "main" | "worktree";

// ---------------------------------------------------------------- Reactive Card Engine (pre-Slice 5)
// Rust owns card state (SQLite + DAG). The UI renders from these events and edits only through `ipc.card*`.

export type CardStatus = "running" | "ready" | "error";
export interface Binding { from: string; to: string }
export interface Card {
  id: string;
  sessionId: string;
  workspaceId: string | null;
  /** Registry key (src/components/cards/registry.ts), e.g. "calendar.event", "code.diff", "tool.generic". */
  kind: string;
  title: string;
  status: CardStatus;
  /** An upstream card changed and this one was not synced automatically. */
  stale: boolean;
  /** Bumped whenever `data` changes. */
  rev: number;
  /** A small linked source node (a utility call that only exists because another tool consumed it). */
  compact: boolean;
  origin: "tool" | "user";
  callId: string | null;
  runId: string | null;
  instanceId: string | null;
  /** `data.args` = the editable inputs of the tool call; every other key is output. */
  data: Record<string, unknown>;
  createdAt: number;
  updatedAt: number;
}
export interface CardEdge { id: string; sessionId: string; from: string; to: string; relation: string; bindings: Binding[]; createdAt: number }
export interface CardSnapshot { cards: Card[]; edges: CardEdge[] }
export type CardReason = "create" | "source" | "edit" | "sync" | "stale" | "refresh";
/** `card:upsert`. `origin` is the card whose edit caused a `sync`/`stale` change. */
export interface CardUpsertEvent { card: Card; reason: CardReason; origin: string | null }
/** `card:edge` (a CardEdge was added or removed). */
export interface CardEdgeEvent { op: "add" | "remove"; edge: CardEdge }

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
  providerPresets: () => invoke<Preset[]>("provider_presets"),
  providerRefreshModels: (accountId: string, force = true) => invoke<RefreshReport>("provider_refresh_models", { accountId, force }),
  providerRefreshAll: () => invoke<RefreshReport[]>("provider_refresh_all"),
  routerCatalog: (accountId: string) => invoke<CatalogView>("router_catalog", { accountId }),
  modelSetInAuto: (accountId: string, modelId: string, on: boolean) => invoke<void>("model_set_in_auto", { accountId, modelId, on }),
  routerSetPin: (accountId: string | null, modelId: string | null) => invoke<void>("router_set_pin", { accountId, modelId }),
  routerSetFallbackModel: (accountId: string | null, modelId: string | null) => invoke<void>("router_set_fallback_model", { accountId, modelId }),
  routerSetPinFallback: (on: boolean) => invoke<void>("router_set_pin_fallback", { on }),
  routerSetPinPipeline: (on: boolean) => invoke<void>("router_set_pin_pipeline", { on }),
  routerSetStrategy: (strategy: Strategy) => invoke<void>("router_set_strategy", { strategy }),
  routerSetAllowPaid: (allow: boolean) => invoke<void>("router_set_allow_paid", { allow }),
  routerSimulate429: (mode?: AutoMode, cooldownSecs?: number) => invoke<boolean>("router_simulate_429", { mode, cooldownSecs }),
  routerClearCooldowns: () => invoke<number>("router_clear_cooldowns"),
  vaultStatus: () => invoke<VaultStatus>("vault_status"),
  chatSend: (sessionId: string, text: string, mode: AutoMode) => invoke<string>("chat_send", { sessionId, text, mode }),
  chatCancel: (runId: string) => invoke<void>("chat_cancel", { runId }),
  chatReset: (sessionId: string) => invoke<void>("chat_reset", { sessionId }),

  cardList: (sessionId: string) => invoke<CardSnapshot>("card_list", { sessionId }),
  /** `patch` maps JSON pointers (e.g. "/args/start") to new values. Resolves with every card that changed. */
  cardEdit: (id: string, patch: Record<string, unknown>) => invoke<Card[]>("card_edit", { id, patch }),
  cardLink: (from: string, to: string, bindings?: Binding[]) => invoke<CardEdge>("card_link", { from, to, bindings }),
  cardUnlink: (from: string, to: string) => invoke<void>("card_unlink", { from, to }),
  cardClearStale: (id: string) => invoke<void>("card_clear_stale", { id }),
  cardDismiss: (id: string) => invoke<void>("card_dismiss", { id }),
  cardClear: (sessionId: string) => invoke<void>("card_clear", { sessionId }),

  worktreeList: () => invoke<WorktreeView[]>("worktree_list"),
  worktreeCreate: (issueNumber: number, base?: string) => invoke<WorktreeView>("worktree_create", { issueNumber, base }),
  worktreeRemove: (id: string, force: boolean, deleteBranch: boolean) => invoke<void>("worktree_remove", { id, force, deleteBranch }),
  worktreeUse: (id: string | null) => invoke<void>("worktree_use", { id }),
  indexStatus: (scope: IndexScope) => invoke<IndexStatusView>("index_status", { scope }),
  indexRebuild: (scope: IndexScope) => invoke<boolean>("index_rebuild", { scope }),
  indexCancel: (scope: IndexScope) => invoke<boolean>("index_cancel", { scope }),
  indexSearch: (query: string, scope: IndexScope, language?: string, pathPrefix?: string) =>
    invoke<IndexSearchResult>("index_search", { query, limit: 25, language: language || null, pathPrefix: pathPrefix || null, scope }),
  indexPin: (path: string, symbol: string | null) => invoke<void>("index_pin", { path, symbol }),
  indexUnpin: (path: string, symbol: string | null) => invoke<void>("index_unpin", { path, symbol }),
  indexSetIgnores: (exclude: string[], include: string[]) => invoke<void>("index_set_ignores", { exclude, include }),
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
  connectorsList: () => invoke<ConnectorsState>("connectors_list"),
  connectorGithubAdd: (args: AddGithubArgs) => invoke<ConnectorInstance>("connector_github_add", { args }),
  connectorUpdate: (id: string, patch: { alias?: string; label?: string; colorTag?: ColorTag }) => invoke<ConnectorInstance>("connector_update", { id, ...patch }),
  connectorSetToken: (id: string, token: string) => invoke<ConnectorInstance>("connector_set_token", { id, token }),
  connectorTest: (id: string) => invoke<ConnectorInstance>("connector_test", { id }),
  connectorRemove: (id: string) => invoke<void>("connector_remove", { id }),
  connectorBind: (instanceId: string, workspaceId: string, enabled: boolean, isDefault: boolean) => invoke<void>("connector_bind", { instanceId, workspaceId, enabled, isDefault }),
  connectorUnbind: (instanceId: string, workspaceId: string) => invoke<void>("connector_unbind", { instanceId, workspaceId }),
  workspaceRepoSet: (workspaceId: string, repo: string | null) => invoke<RepoView | null>("workspace_repo_set", { workspaceId, repo }),
  githubListIssues: (labels: string[], issueState = "open", instance?: string) => invoke<IssueSummary[]>("github_list_issues", { issueState, labels, limit: 30, instance: instance ?? null }),
  githubPin: (number: number, instance?: string) => invoke<string>("github_pin", { number, instance: instance ?? null }),
  pipelineStart: (issueNumber: number, instance?: string) => invoke<IssueRun>("pipeline_start", { issueNumber, instance: instance ?? null }),
  pipelineList: () => invoke<IssueRun[]>("pipeline_list"),
  pipelineResume: (runId: string) => invoke<IssueRun>("pipeline_resume", { runId }),
  pipelineCancel: (runId: string) => invoke<boolean>("pipeline_cancel", { runId }),
  pipelineForget: (runId: string) => invoke<void>("pipeline_forget", { runId }),
  pipelineAddressReview: (prNumber: number, instance?: string) => invoke<IssueRun>("pipeline_address_review", { prNumber, instance: instance ?? null }),
  autopilotGet: () => invoke<AutopilotView>("autopilot_get"),
  autopilotSet: (config: AutopilotConfig) => invoke<AutopilotView>("autopilot_set", { config }),
  autopilotPollNow: () => invoke<PollReport>("autopilot_poll_now"),
  issuesSync: (instance?: string) => invoke<SyncReport>("issues_sync", { instance: instance ?? null }),
  issuesIndexed: () => invoke<IssueMeta[]>("issues_indexed"),
  issuesSearch: (query: string, limit?: number) => invoke<IssueHit[]>("issues_search", { query, limit: limit ?? null }),
  issuePin: (number: number, pinned: boolean) => invoke<boolean>("issue_pin", { number, pinned }),
  previewStart: (worktreeId: string) => invoke<PreviewInfo>("preview_start", { worktreeId }),
  previewStop: () => invoke<boolean>("preview_stop"),
  previewStatus: () => invoke<PreviewInfo>("preview_status"),
  githubPrGet: (number: number, instance?: string) => invoke<PrView>("github_pr_get", { number, instance: instance ?? null }),
  githubPrReview: (args: Record<string, unknown>) => invoke<string>("github_pr_review", { args }),
  githubPrReady: (args: Record<string, unknown>) => invoke<string>("github_pr_ready", { args }),
  githubPrMerge: (args: Record<string, unknown>) => invoke<string>("github_pr_merge", { args }),
  auditRecent: (limit?: number) => invoke<AuditEntry[]>("audit_recent", { limit }),
};

export const events = {
  onIndexProgress: (cb: (e: { scope: string; phase: string; done: number; total: number; current: string }) => void): Promise<UnlistenFn> => listen("index:progress", (e) => cb(e.payload as never)),
  onIndexDone: (cb: () => void): Promise<UnlistenFn> => listen("index:done", () => cb()),
  onIndexChanged: (cb: () => void): Promise<UnlistenFn> => listen("index:changed", () => cb()),
  onIndexWatcher: (cb: () => void): Promise<UnlistenFn> => listen("index:watcher", () => cb()),
  onIndexStack: (cb: () => void): Promise<UnlistenFn> => listen("index:stack", () => cb()),
  onPill: (cb: (p: RouterPill | null) => void): Promise<UnlistenFn> => listen<RouterPill | null>("router:pill", (e) => cb(e.payload)),
  onFailover: (cb: (e: FailoverEvent) => void): Promise<UnlistenFn> => listen<FailoverEvent>("router:failover", (e) => cb(e.payload)),
  onQuota: (cb: () => void): Promise<UnlistenFn> => listen("router:quota", () => cb()),
  onModels: (cb: (e: { accountId: string; ok: boolean; count?: number; error?: string }) => void): Promise<UnlistenFn> =>
    listen<{ accountId: string; ok: boolean; count?: number; error?: string }>("router:models", (e) => cb(e.payload)),
  onFallback: (cb: (e: { account: string; model: string }) => void): Promise<UnlistenFn> => listen<{ account: string; model: string }>("router:fallback", (e) => cb(e.payload)),
  onExecStarted: (cb: (e: ExecStarted) => void): Promise<UnlistenFn> => listen<ExecStarted>("exec:started", (e) => cb(e.payload)),
  onExecOutput: (cb: (e: ExecOutput) => void): Promise<UnlistenFn> => listen<ExecOutput>("exec:output", (e) => cb(e.payload)),
  onExecFinished: (cb: (e: ExecFinished) => void): Promise<UnlistenFn> => listen<ExecFinished>("exec:finished", (e) => cb(e.payload)),
  onApprovalRequest: (cb: (e: ApprovalRequest) => void): Promise<UnlistenFn> => listen<ApprovalRequest>("approval:request", (e) => cb(e.payload)),
  onApprovalResolved: (cb: (e: { id: string; outcome: string }) => void): Promise<UnlistenFn> => listen<{ id: string; outcome: string }>("approval:resolved", (e) => cb(e.payload)),
  onVerifyStarted: (cb: (e: { verifyId: string; steps: { id: string; name: string }[] }) => void): Promise<UnlistenFn> => listen("verify:started", (e) => cb(e.payload as never)),
  onVerifyStep: (cb: (e: { verifyId: string; step: StepResult }) => void): Promise<UnlistenFn> => listen("verify:step", (e) => cb(e.payload as never)),
  onVerifyFinished: (cb: (e: { report: VerifyReport }) => void): Promise<UnlistenFn> => listen("verify:finished", (e) => cb(e.payload as never)),
  onCardUpsert: (cb: (e: CardUpsertEvent) => void): Promise<UnlistenFn> => listen<CardUpsertEvent>("card:upsert", (e) => cb(e.payload)),
  onCardEdge: (cb: (e: CardEdgeEvent) => void): Promise<UnlistenFn> => listen<CardEdgeEvent>("card:edge", (e) => cb(e.payload)),
  onCardRemove: (cb: (id: string) => void): Promise<UnlistenFn> => listen<{ id: string }>("card:remove", (e) => cb(e.payload.id)),
  onCardCleared: (cb: (sessionId: string) => void): Promise<UnlistenFn> => listen<{ sessionId: string }>("card:cleared", (e) => cb(e.payload.sessionId)),
  onConnectorsChanged: (cb: () => void): Promise<UnlistenFn> => listen("connectors:changed", () => cb()),
  onPipelineUpdate: (cb: (run: IssueRun) => void): Promise<UnlistenFn> => listen<{ run: IssueRun }>("pipeline:update", (e) => cb(e.payload.run)),
  onPipelineChanged: (cb: () => void): Promise<UnlistenFn> => listen("pipeline:changed", () => cb()),
  onPipelineEvent: (cb: (e: { runId: string; event: { type?: string; name?: string } }) => void): Promise<UnlistenFn> => listen("pipeline:event", (e) => cb(e.payload as never)),
  onAutopilotStatus: (cb: (r: PollReport) => void): Promise<UnlistenFn> => listen<{ report: PollReport }>("autopilot:status", (e) => cb(e.payload.report)),
  onPreviewState: (cb: (p: PreviewInfo) => void): Promise<UnlistenFn> => listen<{ preview: PreviewInfo }>("preview:state", (e) => cb(e.payload.preview)),
  onChat: (cb: (e: ChatEventPayload) => void): Promise<UnlistenFn> => listen<ChatEventPayload>("chat:event", (e) => cb(e.payload)),
};
