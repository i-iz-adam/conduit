# Slice 4 notes: FTS5 code indexer, stack detection, watcher, search

## What exists now
- **Stack detection** (`exec/stack.rs`): `detect_stack` finds Rust, Node/TypeScript, Python and Go projects up to 4 folders deep (pruned by the same ignore rules), Cargo/npm/pnpm workspaces, package managers and framework tags. Stored as JSON in `workspaces.stack_json` and refreshed on every scan and whenever the watcher sees a manifest change (`Cargo.toml`, `package.json`, lockfiles, `tsconfig*.json`, `pyproject.toml`, `go.mod`, ...). `Layout`/`detect_layout` are unchanged for `policy.rs` and `verify/config.rs`.
- **Ignore rules** (`index/rules.rs`): built-in skip folders, secret/key/certificate names, lockfiles, binary extensions, minified/generated names; `.gitignore` (nested, negation), `.git/info/exclude`, the global excludes file and `.conduitignore` via the `ignore` crate; per-workspace `exclude` patterns and `include` overrides for built-in folders (`workspaces.ignore_overrides_json`). Content rules: NUL sniffing (UTF-8/UTF-16 BOMs handled first), `@generated` headers, minified bundles, 1 MiB cap, 50 000 file cap. Symlinks and Windows reparse points are never followed.
- **Indexer** (`index/indexer.rs`, `db/index_store.rs`, `db/schema_v4.sql`): blake3 hashes, stat fast path (unchanged files are not even read), one transaction per 64 files, idempotent per-file and full indexing, deletes/renames/ignored-now handled. Code goes to `code_fts` (trigram; columns path, symbol, content), prose to `memory_fts` (porter, bucket `doc`), every document also gets a path/headings row in `code_fts` so it is findable by file name. Chunks are about 60 lines (cut before a symbol where possible, otherwise 8 lines of overlap) with titles such as `fn quota::pick`, `fn quota::Quota::pick`, `class Router`, `method Router.pick`, `def Router.pick`, `func Router.Pick`.
- **Watcher** (`index/watch.rs`): `Coalescer` (pure, debounce 300 ms, flush at most every 2 s, final state per path wins, more than 2000 paths or an overflow/error becomes one incremental rescan), `FsWatcher` trait with a `notify` 8 implementation, a driver loop that drops ignored events before they reach the debouncer, retries locked files (1, 2, 4, 8, 16 s) and stops cleanly. Workspace switch stops the old watchers.
- **Search** (`index/search.rs`): every term is a quoted FTS5 phrase, so no model or user text can cause a syntax error. Trigram for identifiers, paths and substrings (3+ characters), porter for docs, AND first with an OR fallback when nothing matches. `score = bm25_norm x recency x entity overlap x pinned` (pure `final_score`). Snippets are plain segments (never HTML) and redacted.
- **Agent tools**: `search_code` and `read_file_range` (both `ToolRisk::Read`, scoped). `read_file_range` shares `read_core` with `read_file`.
- **IPC/UI**: `index_status`, `index_rebuild`, `index_cancel`, `index_search`, `index_pin`, `index_unpin`, `index_set_ignores`; events `index:progress|done|changed|watcher|stack`. The Memory view replaces the placeholder; the top-bar "Re-Index" button runs a rebuild.

## Decisions (veto any of them)
1. **Worktrees get their own index scope** (`wt:<worktree id>`), built on first use and kept fresh by its own watcher. Not an overlay on the main index: an overlay silently goes stale when main changes. The cost is one full index per worktree (about 1 s for this repo). Before every `search_code` the tool runs a quick stat-based sync (skipped if the last sync was under 1.5 s ago), so the agent sees its own edits even inside the watcher's debounce window. The worktree index is deleted when the worktree is removed.
2. `read_file` now **masks credentials** in what it returns and **refuses secret files** (`.env*`, keys, certificates). This changes a Slice 3 tool; the shared code is `fs_tools::read_core`.
3. Prose hits are weighted 0.85 against code hits (stemmed matches should not beat an exact symbol).
4. Recency never drops below 0.6 so old code stays findable (spec formula, floored).
5. Folders with no `.git` and no manifest are not auto-indexed on open (use Re-Index). Auto-index and watch start when a workspace or worktree becomes active.
6. Schema v4 drops the old `code_fts` demo rows and the empty Slice 1 `indexed_files`; a database that had `code_fts` rows is flagged `index.needs_rebuild`.
7. Pins are keyed by path and symbol title (not chunk id) so they survive re-indexing; a detected rename moves them.

## Known limits
- Symbol extraction is line- and indentation-based, not a parser (declarations inside multi-line strings look real; two functions on one line give one symbol).
- Secret redaction covers well-known token shapes and `key = "value"` assignments, not arbitrary high-entropy strings.
- `detect_layout` (used by verify and the allow-list) still only looks at the root, `src-tauri` and one level down; the new `StackInfo` has the full picture for Slice 6 to use.
- `.git/info/exclude` is read only when `.git` is a directory (a worktree's `.git` file is not followed).
- Windows behaviour (ReadDirectoryChangesW, junctions, locked files, `\\?\` paths) is written to the documented semantics but was not run here.
