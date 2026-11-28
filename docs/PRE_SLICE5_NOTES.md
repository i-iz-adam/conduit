# Pre-Slice 5 notes: Reactive Card Engine and Workbench layout

Landed as a foundation change, not a slice. Contract and recipes: `docs/CARDS.md`.

## What changed
- **Rust:** new `cards/` module (types, graph, bus, flow), schema v5 (`cards`, `card_edges`), `db/cards.rs`, `ipc/cards.rs`
  (7 commands), `Tool::card_mode` / `Tool::card` (default `Never`, so existing tools are unchanged), `AgentConfig.cards`,
  `agent/card_tools.rs` (`draft_event`). `current_time` and `read_file` are `OnConsume`; `write_file` and `str_replace`
  are `Always` (`code.diff`). `chat_reset` clears the session's cards.
- **React:** `CardRegistry`, `CardShell`, five built-in bodies, `stores/cards.ts`, `CardCanvas` (columns + SVG connectors),
  `ContextGraph` rail (collapsible), `WorkbenchHeader` (`Connected Ops | GitHub Self-Dev`), tier pills moved to the
  Conductor input footer, tool calls are compact lines with a `card ->` chip.

## Decisions (veto any of them)
1. **Edges are inferred from values, not declared by the model.** Weak models rarely pass ids correctly, so the engine
   links a call to the newest earlier card that exported a value found in its arguments. Explicit `depends_on` exists too.
2. **Live bindings are opt-in per tool** (`live_args`). Default edges only flag `stale`, because silently rewriting a
   finished diff's path would be wrong. `draft_event` opts in `start`/`end`.
3. **No automatic tool re-run** when an upstream edit makes a card stale; the badge says so and can be dismissed.
4. **Cards persist across restarts** and belong to the `workbench` session; chat "Clear" and "Clear canvas" remove them.
5. **The mode toggle is a lens, not a separate graph.** A connected chain follows its `github` member.
6. `draft_event` is a side-effect-free reference tool (`ToolRisk::Read`); it exists so the `current_time -> draft_event`
   chain works and so there is a template to copy. The Calendar connector (Issue #5) reuses the `calendar.event` kind.
7. **Markdown in assistant bubbles** (`components/chat/Markdown.tsx`, `react-markdown` + `remark-gfm`): raw HTML from the model is never rendered, and links are shown but not followed (a click would navigate the WebView away from the app; opening them externally needs `tauri-plugin-opener` registered in Rust, not done yet). Tool output stays plain text.
8. Tests added: 22 Rust (graph, flow, agent end-to-end, migration), 15 vitest (layout, lens, connector path, pointers, markdown).
   New dev dependency: `vitest` (`pnpm test`).

## Not done here
- Live "running" cards, connector instance pills (needs the Connections Hub), re-run from a stale card.
- `README.md` links; `pnpm-lock.yaml` must be refreshed with `pnpm install` (vitest was added).
