# Conduit — Bootstrap Roadmap: Getting to Self-Development from GitHub Issues

This document answers one question: **What is the absolute minimum you need to build manually before Conduit can safely pick up GitHub issues, write code, run tests, and open PRs to build the rest of itself?**

---

## Status

| Slice | Content | State |
| :-- | :-- | :-- |
| 1-4 | Shell, provider router + quotas, worktrees/exec/verify/approvals, FTS5 code indexer | Done |
| **Pre-5** | **Reactive Card Engine (CardRegistry + Card State Bus + DAG + CardEdge events), Workbench layout (mode toggle, Context Graph rail, router pills in the input footer)** | **Done. Source of truth: `docs/CARDS.md`** |
| 5 | GitHub connector (`octocrab`), issue and PR cards | Next |
| 6 | Issue-to-PR loop + PR Card | After 5 |

**Rule for every slice from here on:** a new capability is a `Tool` (+ `card_mode`/`card`) and a registered card kind.
Do not add card state, edges, connector lines or sync logic; read `docs/CARDS.md` first.

---

## The Short Answer: Milestone M1 (6 Core Pieces)

You do **not** need Gmail, Discord, Calendar, Soul/Skills Studio, or the Automations UI before Conduit can start building itself. You only need **6 foundational pieces** (Milestone M1):

| # | Component | Minimal M1 Scope | Explicitly Deferred Until Post-M1 |
| :--- | :--- | :--- | :--- |
| **1** | **Tauri v2 Shell + Workspace Switcher** | Open `~/dev/conduit` as a workspace; basic dark UI with Chat + Diff/PR panel. | Multi-card SVG connectors, Calendar/Email/Discord cards. |
| **2** | **Provider Router + Quota Tracker** | OpenAI/Anthropic/Gemini streaming + basic `429` failover + OS Keyring storage. | Fancy quota analytics charts & drag-to-reorder UI. |
| **3** | **Local File, Git Worktree & PTY Tools** | Read/write files scoped to a worktree, run `git worktree add`, run `cargo test` / `pnpm build`. | Full interactive xterm.js multi-tab terminal. |
| **4** | **SQLite FTS5 Codebase Indexer** | Index workspace source files on startup + `notify` watcher so the agent can search symbols fast. | Email/Discord/Chat indexing & Memory Manager UI. |
| **5** | **GitHub Connector (`octocrab`)** | Poll/fetch issues with label `conduit:auto`, push branch, open Draft PR, read PR review comments. | Multi-account GitHub OAuth PKCE modal (use a PAT in Keyring for M1). |
| **6** | **Minimal Issue-to-PR Loop + PR Card** | Click "Work on Issue #X" $\rightarrow$ spawn worktree $\rightarrow$ edit $\rightarrow$ verify $\rightarrow$ open Draft PR $\rightarrow$ review diff in UI. The Issue and PR are `github.issue` / `github.pr` **registered card kinds** (`CardMode::Always`), the PR card `depends_on` its issue card, and the diff is the existing `code.diff` card; the card engine draws the links. | Full Cron Scheduler & Soul self-mutation engine. |

**Estimated build effort to reach M1:** ~1–2 focused weekends (or ~4–6 days of steady AI-assisted coding). Once M1 is running, you stop writing boilerplate by hand and switch to **filing GitHub issues and reviewing Conduit's PRs**.

---

## Step-by-Step Build Sequence to M1

### Step 1: Scaffold & Vault (Day 1)
1. Initialize Tauri v2 (`pnpm create tauri-app` with React + TypeScript + Tailwind).
2. Add Rust crates (already present after Slice 4 except `octocrab`): `tokio`, `rusqlite` (with `bundled` feature for FTS5), `reqwest`, `serde`, `octocrab`, `notify`, `blake3`, and OS keyring support.
3. Implement `db/mod.rs` with the schema from `CONDUIT_ARCHITECTURE.md` and `vault/mod.rs` to store API keys & a GitHub PAT securely.

### Step 2: Quota-Aware Router & Agent Loop (Day 2)
1. Build `router/mod.rs` with a unified `ChatMessage` + `ToolCall` streaming interface across Gemini, Claude, and local Ollama.
2. Add the `model_quotas` check before each call and automatic `429` cooldown + failover.
3. Build a clean agent loop in Rust: `LLM -> ToolCall -> Execute -> Feed Result -> Repeat` (capped at e.g. 25 turns per issue).

### Step 3: Scoped Worktree & Verification Gate (Day 3)
1. Implement `git/worktree.rs`:
   * `create_worktree(repo_path, issue_num)` $\rightarrow$ creates `../conduit-wt-issue-{N}` on branch `conduit/issue-{N}`.
   * `get_diff(worktree_path)` $\rightarrow$ returns structured hunks for the UI.
   * `cleanup_worktree(worktree_path)` $\rightarrow$ removes worktree after merge.
2. Implement `verify_worktree(worktree_path)` running `cargo check`, `cargo test`, and `pnpm build`, returning structured compiler errors back to the agent so it can self-fix before opening a PR.

### Step 4: FTS5 Code Search Tool (Day 3–4)
1. Walk the workspace directory (skipping `target/`, `node_modules/`, `.git/`), hash with `blake3`, and insert into `memory_fts`.
2. Expose `search_code(query)` and `read_file_range(path, start, end)` as tools to the agent.

### Step 5: GitHub Issue & PR Integration (Day 4–5)
0. Each GitHub tool is an `agent::Tool` with `card_mode() = Always` and a `card()` returning kind `github.issue` / `github.pr`; register the two React bodies in `src/components/cards/builtin/index.ts` (recipe in `docs/CARDS.md`). The PR `CardDraft` sets `depends_on: [issue_card_id]`.
1. Wire `octocrab` with your GitHub PAT from the OS Keyring.
2. Expose 4 backend commands:
   * `github_list_issues(owner, repo, label)`
   * `github_start_issue(issue_number)` (triggers the worktree + agent + verify + Draft PR pipeline)
   * `github_get_pr(pr_number)` (fetches diff, CI checks, and review comments)
   * `github_submit_review(pr_number, action, comments)` & `github_merge_pr(pr_number)`
3. Add a **"Launch Preview Build"** button on the PR Card that runs `CONDUIT_PROFILE=dev pnpm tauri dev` inside the worktree so you can visually test Conduit's new UI before merging.

---

## Milestone M1 Reached: How You Build Everything Else

Once M1 is live, open `conduit` inside **Conduit** and file structured GitHub issues with the `conduit:auto` label. Keep each issue focused on one vertical slice so the agent's PRs stay small and easy to review:

### Starter Self-Dev GitHub Issue Backlog
1. **Issue #1:** *Add Multi-Instance Connections Hub UI + `connector_instances` CRUD commands*
2. **Issue #2:** *Implement OAuth 2.0 PKCE local loopback server (`127.0.0.1`) in Rust*
3. **Issue #3:** *Add Gmail Connector (multi-account support with `alias` & `color_tag` pills) + Interactive Email Card*
4. **Issue #4:** *Add Discord Connector (multi-bot Gateway support) + Interactive Discord Card*
5. **Issue #5:** *Add Google Calendar Connector + Reactive Calendar-to-Email Card Sync*
6. **Issue #6:** *Build Settings UI for Provider Quotas, Reset Timers & Strategy Toggle*
7. **Issue #7:** *Build Tokio Cron Scheduler & Pending Decisions Queue*
8. **Issue #8:** *Build Soul (`soul.md`) & Auto-Skills Studio with Diff Proposals*

### Rules for Free-Tier Models Implementing Issues

1. Read `docs/CARDS.md` and `docs/CONDUIT_ARCHITECTURE.md` section 3A before touching tools or the Workbench.
2. New tool = implement `Tool`, set `card_mode()`, optionally `card()`; register it in `agent/tools.rs`. Copy `agent/card_tools.rs`.
3. New card = one body component + one `registerCard` line in `builtin/index.ts`. Copy `CalendarEventCard.tsx`.
4. Never write to card tables, emit `card:*` events or draw connector lines yourself; use `CardBus` / `ipc.card*`.
5. Verification before opening a PR: `cargo check --tests`, `cargo test --lib`, `pnpm typecheck`, `pnpm test`, `pnpm build`.

### Rules for High-Success Autonomous PRs
* **Always include acceptance criteria** in the GitHub issue (e.g., *"Must pass `cargo test` and render the instance color pill on the card header"*).
* **Review PRs inside Conduit's PR Card:** If something looks off, leave an inline comment on the PR and click **"Address Review Comments"**—Conduit re-opens the same worktree, fixes the feedback, pushes, and updates the PR.