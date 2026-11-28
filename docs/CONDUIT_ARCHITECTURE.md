# Conduit — Final Architecture & Engineering Specification

**Target Stack:** Tauri v2 (`tauri 2.12+`) • Rust (`tokio`, `rusqlite` FTS5, `octocrab 0.54+`) • React 19 + TypeScript + Tailwind CSS  
**Design Paradigm:** Local-First AI Workstation — Chat as the steering wheel, Interactive Tool Cards as the live dashboard, and SQLite FTS5 as deterministic memory.

---

## 1. Repository & Module Layout

```text
conduit/
├── docs/
│   ├── CONDUIT_ARCHITECTURE.md
│   └── BOOTSTRAP_SELF_DEV_ROADMAP.md
├── src/                                # React + TypeScript Frontend
│   ├── components/
│   │   ├── rail/                       # Workspace Switcher + 7-View Icon Rail
│   │   ├── cards/                      # CardRegistry (registry.ts) + CardShell + builtin/ bodies (calendar.event, code.diff, file.read, tool.current_time, tool.generic; email/discord/github.* added by connectors)
│   │   ├── workbench/                  # CardCanvas (columns + live SVG connectors), ContextGraph rail, mode header
│   │   ├── chat/                       # Conductor: compact tool lines, input footer with Fast/Coding/Reasoning pills
│   │   ├── director/                   # Multi-Agent Supervisor + Split Diff/Research
│   │   └── settings/                   # Providers/Quotas, Connections Hub, Security, Soul/Skills, Memory
│   ├── stores/                         # Zustand stores synced with Tauri IPC events
│   └── lib/ipc.ts                      # Typed wrappers around invoke() and listen()
└── src-tauri/                          # Rust Backend Engine
    ├── Cargo.toml
    └── src/
        ├── main.rs                     # Tauri v2 bootstrap & plugin registration
        ├── db/                         # SQLite WAL + FTS5 + Entity Graph + Migrations
        ├── vault/                      # OS Keyring wrapper (secrets never leave Rust)
        ├── router/                     # Multi-provider LLM client + Quota tracker + Auto-Model failover
        ├── connectors/                 # Multi-instance ConnectorManager (Gmail, Discord, GitHub, Calendar, MCP)
        ├── git/                        # Git worktree manager + local diff/status/PTY runner
        ├── scheduler/                  # Tokio cron scheduler + live event watchers
        ├── memory/                     # Incremental notify watcher + BM25/FTS5 query engine
        ├── soul/                       # soul.md + skills/*.yaml loader + versioned diff applier
        └── ipc/                        # Tauri #[tauri::command] handlers & card:sync event emitter
```

---

## 2. Multi-Instance Connector Architecture

Users rarely have just one account per service. Conduit treats every integration as a **Connector Type** that can have **N independent Connector Instances** (e.g., `Gmail: Work`, `Gmail: Games`, `Gmail: Personal`; `Discord: DevOps Bot`, `Discord: Community Bot`; `GitHub: Personal`, `GitHub: Work Org`).

### 2.1 Instance Identity & Visual Disambiguation
Every connector instance is assigned four identity fields at setup time:
1. **`instance_id`** (UUID) — Internal key used by the Rust backend and OS Keyring.
2. **`alias`** (String, unique per type) — Human-readable handle (e.g., `work-gmail`, `games-gmail`, `dev-bot`, `mod-bot`).
3. **`color_tag`** (Hex/Token) — Consistent visual accent (`indigo`, `emerald`, `amber`, `rose`, `cyan`, `violet`) rendered as a pill border and dot on every card, chat citation, and notification.
4. **`auth_method`** — `oauth2_pkce`, `bot_token`, `pat`, or `mcp_stdio`.

**How it looks in the UI:**
* **On Tool Cards:** Every card header displays a colored instance pill right next to the service icon—e.g., `[Mail Icon] Email Draft` + `[● Work Gmail]` (indigo) vs `[● Games Gmail]` (amber), or `[Discord Icon] #release-eng` + `[● DevOps Bot]`.
* **In Chat & Prompts:** You can reference instances naturally (`@work-gmail`, `@dev-bot`) or let Conduit resolve the default automatically via **Workspace Bindings**.
* **In Connections Hub:** Instances are grouped under their service family with an **`+ Add Another Account / Bot`** button on each group, showing independent status, scopes, and rate-limit health.

### 2.2 Workspace Default Bindings & Guardrails
Each folder-bound Workspace can override which connector instances are active and which one is the **default** for that service:
* **`conduit-app` Workspace:** Defaults to `GitHub: Personal`, `Discord: DevOps Bot`, `Gmail: Work`. (`Gmail: Games` is **disabled** in this workspace so personal/gaming emails never leak into dev context.)
* **`personal-ops` Workspace:** Enables `Gmail: Personal`, `Gmail: Games`, `Google Calendar: Personal`.

### 2.3 Rust Connector Trait
```rust
#[async_trait]
pub trait ConnectorInstance: Send + Sync {
    fn instance_id(&self) -> &str;
    fn connector_type(&self) -> ConnectorType; // Gmail, Discord, GitHub, Calendar, Mcp
    fn alias(&self) -> &str;
    fn color_tag(&self) -> &str;

    /// Returns tool schemas namespaced with the instance alias if multiple exist
    /// e.g., `gmail.send_draft` with required `instance_id` parameter
    fn tool_definitions(&self) -> Vec<ToolDefinition>;

    async fn health_check(&self) -> Result<HealthStatus, ConnectorError>;
    async fn execute_tool(&self, call: ToolCall) -> Result<CardPayload, ConnectorError>;
}
```

> **Implementation note (supersedes the `CardPayload` above):** connector tools are ordinary `agent::Tool` implementations.
> They become Workbench cards through `Tool::card_mode()` and `Tool::card() -> CardDraft` (see section 3A and `docs/CARDS.md`).
> `CardDraft` *is* the `CardPayload`: it carries the card `kind`, `data`, `instance_id` (drives the coloured pill), `exports`,
> `live_args` and `depends_on`. Connectors never create cards, edges or events themselves.

---

## 3A. Reactive Card Engine (Card State Bus + DAG)

The Workbench is a live dependency graph. **Any** tool call can become a card, cards declare what they depend on, and
the UI draws and keeps the graph in sync. This is the foundation every connector and the GitHub flow plug into.
Full contract and recipes: **`docs/CARDS.md`** (source of truth).

* **Rust, `src-tauri/src/cards/`:** `CardBus` is the single writer (SQLite `cards` + `card_edges`, `card:*` events).
  `graph.rs` holds all sync rules as pure functions. `flow.rs` (`CardRun`) turns an agent run's tool calls into cards
  and edges. A tool opts in with `card_mode()` (`Never` | `OnConsume` | `Always`) and optionally `card()`.
* **React, `src/components/cards/registry.ts`:** `CardRegistry` maps `kind` -> component. `CardCanvas` lays cards out in
  dependency columns and draws a live SVG bezier for every **CardEdge**; `ContextGraph` lists nodes and links.
* **Automatic edges:** if Tool B's arguments contain a value Tool A exported (`current_time` -> `draft_event`,
  `read_file` -> `code.diff`), both cards appear and are linked. Read-only utilities stay one compact line in the
  Conductor and materialize as small linked source nodes only when consumed.
* **Editing reacts:** editing a field on any card calls `card_edit`; Rust updates state and, in one transaction, copies
  bound fields into downstream cards (`reason: sync`) or flags them `stale`, then emits `card:upsert` events.
* **IPC events:** `card:upsert {card, reason, origin}`, `card:edge {op, edge}`, `card:remove {id}`, `card:cleared {sessionId}`.

Card kinds in this spec (Email, Calendar, Discord, CodeDiff, GitHubIssue, GitHubPR) are registry entries
(`email.draft`, `calendar.event`, `discord.thread`, `code.diff`, `github.issue`, `github.pr`) produced by their
tools; none needs engine changes.

### Workbench layout (matches `conduit-final-prototype.html`)

* **Header:** `Connected Ops | GitHub Self-Dev` toggle (a *lens* over the same card graph; a connected chain follows its
  `github` member, so lines are never cut) and a contextual hint.
* **Left, Conductor:** compact tool lines (click to expand, `card ->` chip jumps to the card), message input, and the
  **`Fast / Coding / Reasoning` router pills in the input footer** next to Clear.
* **Centre:** card canvas with SVG connectors (gradient indigo-cyan, dashed amber when stale, pulse on sync).
* **Right:** collapsible **Context Graph** rail (nodes, in/out counts, links with `live`/`flag`).

---

## 3. Clean GitHub Integration (Issues, Worktrees & PR Reviews)

Built natively in Rust using **`octocrab` (v0.54+)** for strongly typed GitHub REST/GraphQL access paired with local `git worktree` management. Supports multiple GitHub instances (e.g., Personal PAT/OAuth + Work Enterprise).

### 3.1 Interactive GitHub Tool Cards
Both are registry kinds (`github.issue`, `github.pr`) produced by `CardMode::Always` tools; the PR card declares `depends_on` its issue card so the Workbench draws the line (see `docs/CARDS.md`).
1. **GitHub Issue Card (`github.issue`):**
   * Displays issue `#number`, title, labels, assignee, linked comments, and body.
   * **One-Click Action Bar:** `[⚡ Assign to Conduit (Spawn Worktree)]` • `[Open in Browser]` • `[Pin to Context]`.
2. **GitHub PR Review Card (`github.pr`):**
   * Displays PR title, head $\rightarrow$ base branch, live **CI Check status** (GitHub Actions), file diff hunks, and inline review comments.
   * **Interactive Controls:** Click any diff line to add an inline comment, ask Conduit to *"Address all review comments on this PR"*, or click **`Approve`**, **`Request Changes`**, or **`Squash & Merge`**.

### 3.2 The Issue-to-PR Autonomous Pipeline
When you assign an issue to Conduit (either by clicking **Assign to Conduit** on an Issue Card or by applying a trigger label like `conduit:auto` on GitHub):
1. **Fetch & Index:** `octocrab` pulls the issue body, comments, and referenced files; FTS5 fetches relevant codebase symbols.
2. **Worktree Isolation:** Rust runs `git worktree add ../conduit-wt-issue-42 -b fix/issue-42 main` so your active working tree is untouched.
3. **Plan & Implement:** The Director spawns a coding agent scoped strictly to `../conduit-wt-issue-42`.
4. **Verification Gate:** The agent runs the workspace's verification commands (`cargo check`, `cargo test`, `pnpm typecheck`, `pnpm build`). If any fail, it iterates up to `max_retries` (default: 3).
5. **Open Draft PR:** On green checks, `octocrab` pushes the branch and opens a **Draft PR** linking `Closes #42` with a summary of changes and test output.
6. **Human Review Queue:** Conduit drops a **GitHub PR Card** into your **Pending Decisions** queue (plus an optional **Launch Preview Build** button when developing Conduit itself).

---

## 4. Quota-Aware Auto-Model Router

Tracks usage per `(provider_id, account_id, model_id)` in SQLite:
* **Rolling Windows:** Supports `5h_window`, `rpd` (requests/day), `rpm`, `tpm`, and `local_unlimited`.
* **Header Parsing:** Automatically reads `x-ratelimit-remaining-*`, `x-ratelimit-reset-*`, and `retry-after` on every response.
* **Auto Selection (`Auto: Fast`, `Auto: Coding`, `Auto: Reasoning`):**
  1. Filter by required capabilities (tools, vision, context length).
  2. Exclude models in `429` cooldown or above the safety cap (default `90%` of free quota).
  3. Rank by strategy: **Free-First** (Free Tier $\rightarrow$ Local Hardware $\rightarrow$ Subscription Pool with most headroom $\rightarrow$ Paid fallback only if enabled) or **Quality-First**.
  4. On `429` mid-request: immediately mark `(account_id, model_id)` in cooldown with its reset timestamp, hot-swap to the next candidate, and emit `router:failover` to update the UI status pill.

---

## 5. Deterministic Memory Index (SQLite FTS5 — Zero Embeddings)

No vector databases, no embedding API calls, no GPU memory overhead.
* **Engine:** Bundled SQLite with `WAL` mode and `FTS5`.
* **Tokenizers:** `unicode61` + `porter` for natural language (chats, emails, issues, notes) and `trigram` for exact code symbols/paths.
* **Ranking Formula:**
  $$\text{Score} = \text{BM25}(\text{query}) \times \text{RecencyDecay}(t) \times \text{EntityOverlapBoost} \times \text{PinnedMultiplier}$$
* **Incremental Indexing:** Rust `notify` crate watches workspace roots (respecting `.gitignore`) and updates only changed files via `blake3` content hashes.

---

## 6. Core SQLite Schema

> The block below is the **design** schema. The implemented schema is versioned (`db/schema.sql` + `schema_v2..v5.sql`,
> migrated via `PRAGMA user_version`) and differs in places (for example verification is `verify_json`, code search is
> `code_fts` with a trigram tokenizer, workspaces carry `stack_json`). Treat the migrations as the source of truth for
> existing tables; the `cards` / `card_edges` tables below match schema v5 exactly.

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL UNIQUE,
    default_branch TEXT NOT NULL DEFAULT 'main',
    is_self_dev INTEGER NOT NULL DEFAULT 0,
    verify_cmd TEXT DEFAULT 'cargo test && pnpm build',
    created_at INTEGER NOT NULL
);

CREATE TABLE connector_instances (
    id TEXT PRIMARY KEY,
    connector_type TEXT NOT NULL,           -- 'gmail', 'discord', 'github', 'gcal', 'mcp'
    alias TEXT NOT NULL,                    -- e.g., 'work-gmail', 'games-gmail', 'dev-bot'
    color_tag TEXT NOT NULL DEFAULT 'indigo',
    auth_method TEXT NOT NULL,              -- 'oauth2_pkce', 'bot_token', 'pat', 'mcp_stdio'
    keyring_key TEXT NOT NULL,              -- Reference inside OS Keyring (never raw secret)
    config_json TEXT NOT NULL DEFAULT '{}', -- Scopes, guild IDs, repo filters, MCP command
    status TEXT NOT NULL DEFAULT 'disconnected',
    created_at INTEGER NOT NULL,
    UNIQUE(connector_type, alias)
);

CREATE TABLE workspace_connector_bindings (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    instance_id TEXT NOT NULL REFERENCES connector_instances(id) ON DELETE CASCADE,
    is_default INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (workspace_id, instance_id)
);

CREATE TABLE provider_accounts (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,                 -- 'gemini', 'anthropic', 'openai', 'ollama'
    label TEXT NOT NULL,                    -- 'Account A', 'Free Studio', 'Minisforum Local'
    tier TEXT NOT NULL,                     -- 'free', 'subscription', 'local', 'paid'
    keyring_key TEXT,
    base_url TEXT,
    enabled INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE model_quotas (
    id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES provider_accounts(id) ON DELETE CASCADE,
    model_id TEXT NOT NULL,
    window_type TEXT NOT NULL,              -- 'rpd', '5h_window', 'unlimited'
    used_count INTEGER NOT NULL DEFAULT 0,
    limit_count INTEGER NOT NULL DEFAULT 0,
    reset_at INTEGER,
    cooldown_until INTEGER,
    priority INTEGER NOT NULL DEFAULT 100
);

CREATE VIRTUAL TABLE memory_fts USING fts5(
    workspace_id UNINDEXED,
    bucket UNINDEXED,                       -- 'code', 'chat', 'email', 'issue', 'fact'
    source_ref UNINDEXED,
    instance_id UNINDEXED,
    title,
    content,
    tokenize = 'porter unicode61'
);

CREATE TABLE entity_edges (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    source_entity TEXT NOT NULL,            -- e.g., 'person:sarah@acme.io'
    target_entity TEXT NOT NULL,            -- e.g., 'github:issue:42'
    relation TEXT NOT NULL,                 -- 'mentioned_in', 'fixes', 'linked_to'
    updated_at INTEGER NOT NULL
);

-- Reactive Card Engine (schema v5, implemented)
CREATE TABLE cards (
    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, workspace_id TEXT,
    kind TEXT NOT NULL,                     -- registry key
    title TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'ready',
    stale INTEGER NOT NULL DEFAULT 0, rev INTEGER NOT NULL DEFAULT 1, compact INTEGER NOT NULL DEFAULT 0,
    origin TEXT NOT NULL DEFAULT 'tool', call_id TEXT, run_id TEXT, instance_id TEXT,
    data_json TEXT NOT NULL DEFAULT '{}',   -- data.args = editable tool inputs
    exports_json TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE card_edges (
    id TEXT PRIMARY KEY,                    -- '{from}>{to}'
    session_id TEXT NOT NULL,
    from_card TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    to_card   TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    relation TEXT NOT NULL DEFAULT 'feeds',
    bindings_json TEXT NOT NULL DEFAULT '[]',  -- [{from,to}] JSON pointers kept in sync
    created_at INTEGER NOT NULL, CHECK (from_card <> to_card)
);

CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    workspace_id TEXT,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    status TEXT NOT NULL                    -- 'ALLOWED', 'APPROVED', 'DENIED', 'FAILOVER'
);
```

---

## 7. Security & Credential Model

1. **OS Keyring Only:** Secrets are stored via `tauri-plugin-keyring-store` (Windows Credential Manager / macOS Keychain / Linux Secret Service). Rust injects `Authorization` headers natively; the WebView never receives raw tokens.
2. **Action Approval Tiers:** Read-only tools auto-run; external writes (`send_email`, `post_discord`, `git_push`, `merge_pr`) always spawn an interactive approval card unless explicitly whitelisted.
3. **Outbound Secret Redaction:** Every prompt passes through a fast Rust regex/entropy filter before leaving the machine, masking `sk-*`, `ghp_*`, `xoxb-*`, and private key blocks.