# Slice 5 notes: multi-instance connector registry + GitHub (octocrab, PAT in keyring)

## What exists now
- **Registry** (`connectors/mod.rs`): N instances per connector type, each with `alias`, `color_tag` (indigo, emerald, amber, rose, cyan, violet), label, auth method, keyring key and per-workspace binding (`workspace_connector_bindings`: `enabled`, `is_default`). Secrets live only in the OS keyring (`connector:<type>:<id>`); nothing returns a token to the WebView; `InstanceRow.keyring_key` is `#[serde(skip)]`.
- **Selection rule** (`pick_instance`, pure): explicit `@alias` (also `github:alias`), else the workspace default, else the only enabled instance, else an error that lists the aliases to choose from. An alias whose instance is not enabled in this workspace is refused (the leak guard from the spec: `Gmail: Games` can never reach `conduit-app`).
- **Add flow**: validate alias/colour/token/API base, check the alias is free (no network), build a client, `GET /user`, and only then write keyring + row (+ binding). A bad token stores nothing. Token replacement is verified before it overwrites the old one.
- **GitHub client** (`connectors/github/client.rs`): `GithubApi` trait over `octocrab 0.54` raw requests (`_get/_post/_put`) with our own small serde types. Reads: whoami (scopes, token expiry, rate limit), list/get issue (+comments), get PR (files with patches, review comments, reviews, CI from check-runs + commit status). Writes (API layer only until Slice 6 uses them): create PR (draft), comment, submit review, merge (squash/merge/rebase, `expected_head_sha`).
- **Agent tools**: `github_list_issues`, `github_get_issue`, `github_get_pr` (Read, auto-run, audited, cards `github.issue` / `github.pr` with the instance pill) and `github_comment` (Write, new `ToolCategory::Github`, approval card by default, policy key `policy.github`).
- **Schema v6**: connector label/identity/health/last_error, `workspaces.github_repo` (+ `github_repo_manual`). The repo is detected from `git remote get-url origin` (https, ssh, scp, git://) and remembered; typing one overrides detection.
- **UI**: Connections Hub (catalog, GitHub detail page, add modal, per-instance test / replace token / remove / workspace toggle / make default, repo field, issue browser with "Pin to Workbench"), the coloured instance pill on cards, GitHub detail in the approval card, "GitHub Writes" row in Settings > Security.

## Decisions (veto any of them)
1. **Opt-in bindings, no "Global" scope.** An instance is usable in a workspace only through an enabled binding. The prototype's "Global" option is not built because it would make personal accounts reachable everywhere by default.
2. **Tools act on the workspace's linked repo only** (no `owner`/`repo` arguments). A prompt-injected issue cannot point the agent at another repository.
3. **GitHub text is untrusted.** Tool output carries a notice, secrets are masked with `index::redact`, and `github_comment` refuses bodies that contain a credential. This lowers prompt-injection risk; it does not remove it. Writes still need your approval.
4. **No octocrab `retry` feature and no JWT/App auth.** `retry` would replay a failed POST (two PRs); the default JWT backend needs aws-lc (NASM on Windows) and is only for GitHub Apps.
5. **Static tool schemas with an optional `instance` argument**, instead of the spec's per-instance dynamic `tool_definitions()`. Stable schemas are easier for weaker models and for prompt caching. The spec's `ConnectorInstance` trait is replaced by `GithubFactory` + `GithubApi` until a second connector type exists to justify the shared trait.
6. HTTP is allowed only for loopback API bases (used by the tests); everything else must be https and carry no credentials.
7. Issues are not yet indexed into `memory_fts` (bucket `issue`). Slice 6 fetches them anyway for the loop; indexing them then avoids syncing twice.
8. Slice 5 also fixes two tests that were already stale in the zip (`db::tests::slice1_...` and `router::tests::seeding_...` named models that `router/seed.rs` no longer seeds).

## Known limits
- Windows behaviour of the keyring, git detection and the Hub was written to the documented semantics and not run here (the sandbox is Linux). PAT verification against real github.com was not run: tests use a local fake that records real requests.
- Response bodies are not size-capped while being read (patches and text fields are capped after parsing).
- Clearing a workspace default is done by turning the instance off and on again; there is no explicit "no default" button.
- Links on cards are copy-only (opening them externally needs `tauri-plugin-opener`).
