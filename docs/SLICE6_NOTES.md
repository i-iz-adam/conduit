# Slice 6: issue-to-PR loop, PR Card, Launch Preview Build, issue memory

## What it does

**Assign to Conduit** (github.issue card, Connections > Issues, or the `conduit:auto` label via Autopilot) starts a *run*:

```
queued -> preparing -> implementing -> verifying -> committing -> pushing -> opening_pr -> done
                          ^   self-fix rounds   |
                          +---------------------+        stops with: attention / failed / cancelled / interrupted
```

1. **preparing**: fetch issue + comments (indexed into issue memory), look for an existing open PR for `conduit/issue-N` (adopt it, never duplicate), `git fetch` the base into `origin/<default>` (PAT via env, see below), create the worktree `conduit/issue-N`, `pnpm install --frozen-lockfile` when `node_modules` is missing.
2. **implementing**: the agent runs scoped to the worktree, max **25 turns** (15 per self-fix / review round). It gets code hints from `search_code` over the main tree and related issues from `search_issues`. It does **not** get `git_push` / `github_open_pr`.
3. **verifying**: the workspace's verification steps (`include_build = true`) through the existing gate. Red -> the failure report goes back to the agent, up to `max_retries` (Director > Verification). Exhausted -> `attention`, nothing pushed.
4. **committing** (only if the tree is dirty) -> **pushing** -> **opening_pr**: `git_commit`, `git_push`, `github_open_pr` run through the normal tool path: tier policy, approval card, audit. Draft PR body ends with `Closes #N` and lists the verification steps. The PR card lands on the Workbench.

**Idempotency / restart**: one `issue_runs` row per (workspace, issue). Re-assigning, polling again, or resuming finds the same row, worktree, branch and PR. At startup active runs become `interrupted` (nothing restarts by itself); **Resume** skips the agent when the worktree already holds changes or commits, then verifies, commits, pushes and opens the PR only for what is missing.

## Push without leaking the PAT

`git push <https://host/owner/repo.git> refs/heads/B:refs/heads/B`. The URL has no credentials. The token travels as a URL-scoped `http.extraHeader` in `GIT_CONFIG_COUNT/KEY_n/VALUE_n` environment variables (git >= 2.31), with credential helpers switched off for that call. Never in argv, the URL, `.git/config` or a file. Only `conduit/*` branches, never `--force`, never `--set-upstream`. Needs a token that can write contents (classic `repo`, fine-grained Contents: read+write).

## PR Card (github.pr)

Live data (`github_pr_get`): diff hunks with line numbers, check runs (polls every 20 s while CI is pending or a run is still working), reviews, inline comments. Click `+` on an added/unchanged line to queue an inline comment; they go out with **Approve / Request changes / Comment only**. **Squash & Merge** always sends `expected_head_sha` and is gated (draft, conflicts, failing or pending CI). **Ready for review** takes a draft out of draft (GraphQL). Every one of these opens an approval card unless GitHub writes are whitelisted. They are *not* available to the chat agent.

**Address Review Comments** reopens the same worktree: reads reviews + inline comments, refuses if GitHub's branch has commits the worktree lacks (never force-pushes), runs the agent (15 turns), verifies, commits `Address review feedback on #N`, pushes (approval).

**Launch Preview Build**: `pnpm tauri dev` in the worktree with `CONDUIT_PROFILE=dev` (own data dir + keyring namespace), its own `CARGO_TARGET_DIR` (`<data>/cargo-target-preview/<workspace>`), port check (Vite devUrl port, default 1420), killed on Stop and on app exit. Output streams to the Director terminal.

## Issue memory

`memory_fts` rows with `bucket='issue'`, `source_ref='issue:N'`, `instance_id` set; metadata in `issue_meta` (schema v7). Incremental sync (only issues whose `updated_at` changed; <= 40 fetched per sync; closed issues removed). Ranking: normalised BM25 x recency decay x entity overlap x pinned (1.5), reusing the code-search formula. Agent tool `search_issues`; `#42` in a query boosts that issue.

## Decisions you can veto

1. Turn budget: 25 for the first pass, 15 per fix/review round (not 25 total).
2. Red verification never opens a PR (no "open draft anyway").
3. The poller never restarts an issue that already has a run (any state); use Resume / Forget in Director.
4. One run at a time (a semaphore): quota and CPU.
5. New worktrees start from `origin/<default>` (fetched over HTTPS with the PAT), falling back to the local branch.
6. Approving your own PR is impossible on GitHub: use a second GitHub connection as reviewer, or merge without approving.
7. Autopilot is off by default, per workspace; the UI warns when Terminal / File write tiers are `auto`.

## Known gaps

* `mark_ready` uses GraphQL via `/graphql`: verified against the fake only. On GitHub Enterprise Server the path may need `/api/graphql`.
* Review comments have no resolved/outdated flag (REST); the agent is told some may already be fixed.
* Only the first 100 files / comments of a PR are shown (existing cap).
* Preview needs the dev port free; a worktree's first `tauri dev` build takes many minutes.
