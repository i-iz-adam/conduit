# Slice 3 notes: worktrees, scoped tools, process runner, verification gate

## What exists now
| Area | Where | Notes |
| --- | --- | --- |
| Path confinement | `src-tauri/src/scope.rs` | Lexical rules (both separators, drive/UNC/verbatim, `..`, ADS, reserved names, trailing dot/space, `.git`/`GIT~1`) then canonical containment (symlinks, junctions), re-checked for `.git` on the real path. |
| Git (CLI, argv only) | `src-tauri/src/git/` | `create_worktree`, `cleanup_worktree`, `get_diff` (structured hunks), `status`, `commit_all`, `detect_default_branch`. |
| Process runner | `src-tauri/src/exec/` | argv only, PATH/PATHEXT resolution (finds `pnpm.cmd`, never the cwd), scrubbed env, timeout, output caps, cancel, streamed `exec:*` events, process-tree kill. |
| Allow-list | `exec/policy.rs` | Stack-aware: cargo, pnpm, node, read-only git. Not a sandbox (see below). |
| Verification | `src-tauri/src/verify/` | Steps are argv lists in `workspaces.verify_json`; parsers for rustc JSON, `cargo test` panics, tsc; retry budget. |
| Approval flow | `agent/approval.rs`, `agent/mod.rs` | validate -> tier -> card -> execute, every decision in `audit_log`. |
| Agent tools | `agent/{fs,exec,git}_tools.rs` | `read_file list_dir write_file str_replace run_command run_verify git_status git_diff git_commit`. |
| UI | `views/DirectorView.tsx`, `components/{approvals,diff,director}` | Worktrees, diff, verification, terminal output, approval dock, Security tab. |

## How a run is scoped
* No worktree selected: the agent can read and search the workspace folder and can change nothing. Write, command and commit tools refuse with an explanation.
* Worktree selected (Director -> "Use in chat"): `ToolContext.root` is the worktree. Edits, commands and commits go through the approval flow.
* A new user message resets the verification retry budget.

## Decisions you may want to veto
1. **Retry budget**: `max_retries` (default 3) means 3 fix-and-retry cycles after the first failure, so at most 4 `run_verify` runs per user message. User-initiated runs from the UI do not consume it.
2. **Shared cargo target dir** per workspace under the data dir (`cargo-target/<workspace-id>`), so every issue worktree reuses compiled dependencies. First build is cold (Tauri's dependency tree takes minutes); later ones are warm. It is separate from your own `src-tauri\target` and from the dev profile's data dir.
3. **Reads are audited too** (`ALLOWED`), per "log every decision". It can get chatty; say if you want reads sampled or dropped.
4. **Child processes get a scrubbed environment** (PATH, profile and toolchain variables only). Anything like `GITHUB_TOKEN` or `*_API_KEY` in Conduit's own environment is not passed on. If a build needs a custom variable, add it to `ENV_ALLOW` in `exec/runner.rs`.
5. **Dropped `workspaces.verify_cmd`** (the `&&` string) in migration v3. Replaced by `verify_json`; empty means auto-detect (`cargo check`, `cargo test`, `pnpm typecheck`, with `pnpm build` on request).
6. **Naming**: `<repo>-wt-issue-N` next to the repo, branch `conduit/issue-N`. The workspace folder must be the git root.
7. **Commits**: refused outside `conduit/*`; GPG signing is disabled for them (a passphrase prompt would hang an unattended run); your git hooks still run; nothing is pushed.
8. **str_replace only**, no `apply_patch`: exact-text replacement is more reliable for models; multi-file changes are several calls. CRLF files stay CRLF.
9. **Approval tiers default to Card** for file writes, terminal and git. Reads are fixed to Auto. Hard Deny is a hard stop even if you would click Approve.
10. **Windows tree-kill uses `taskkill /T /F`**, not Job Objects (no unsafe code I could not compile here). A grandchild whose parent already exited before the kill can survive. Job Objects are the upgrade path.
11. Per-hunk Accept/Reject from the prototype's diff card is not in this slice (it is a write path of its own).

## Honest limits
* **The allow-list is not a sandbox.** An approved `cargo test` runs build scripts and tests with your privileges. The boundaries are the approval card (it shows the exact argv), a worktree-confined cwd and the scrubbed env.
* **Check-then-use race** on paths: a directory swapped for a link between our check and the open is not closed without handle-relative opens. The agent has no tool that creates links, and writes use temp-file + rename (which also defeats hard links).
* A fresh worktree has no `node_modules`; `pnpm typecheck` reports that and the Director view offers `pnpm install --frozen-lockfile`.
* `exec/stack.rs` is a minimal seed (root, `src-tauri`, one level down). Slice 4 owns real stack detection.

## Run it
```powershell
pnpm install
cd src-tauri
cargo test
cargo check
cd ..
pnpm typecheck
pnpm tauri dev
```
Dev profile (separate data dir and keyring namespace):
```powershell
$env:CONDUIT_PROFILE = "dev"
pnpm tauri dev
```
