# Reactive Card Engine: source of truth

Read this before adding **any** tool, connector or Workbench card. The engine already does layout, linking, connector
lines, syncing and staleness. A new card is a few lines in two places. **Do not** build card state, edges, SVG lines or
sync logic anywhere else.

## 1. Mental model

* A **Card** is one node on the Workbench: the result of a tool call (a diff, a draft, a PR, a source value).
* A **CardEdge** `from -> to` means "`from` feeds `to`". Cards plus edges form a **DAG** (cycles are refused in Rust and
  by a schema `CHECK` against self loops).
* **Rust owns the state** (SQLite `cards`, `card_edges`). React renders from `card:*` events and edits only through
  `ipc.card*`. If you find yourself keeping card state in a component, stop.
* The **Conductor** (chat) stays compact. A read-only utility call is one line in the chat; it appears on the Workbench
  only as a small linked **source node** when a later tool call consumes its output.

```
tool call --(agent loop)--> Tool::card_mode / Tool::card --> CardRun (links, materializes) --> CardBus
   CardBus --> SQLite (cards, card_edges)  and  card:upsert / card:edge events --> useCards store --> CardCanvas
   UI edit --> ipc.cardEdit --> CardBus.edit --> apply + plan_sync (one transaction) --> card:upsert events
```

## 2. Files

| Side | File | Role |
| :-- | :-- | :-- |
| Rust | `src-tauri/src/cards/types.rs` | `Card`, `CardEdge`, `Binding`, `Export`, `CardMode`, `CardDraft`, `CardInput`, `generic_draft` |
| Rust | `src-tauri/src/cards/graph.rs` | Pure: JSON pointers, `would_cycle`, `plan_sync` (all sync rules, unit-tested) |
| Rust | `src-tauri/src/cards/bus.rs` | `CardBus`: the only writer; emits `card:*` events |
| Rust | `src-tauri/src/cards/flow.rs` | `CardRun`: per agent run, decides which results become cards and what feeds what |
| Rust | `src-tauri/src/db/cards.rs`, `db/schema_v5.sql` | Persistence; `apply_card_edit` = edit + downstream sync in one transaction |
| Rust | `src-tauri/src/ipc/cards.rs` | `card_list/edit/link/unlink/clear_stale/dismiss/clear` |
| Rust | `src-tauri/src/agent/card_tools.rs` | `draft_event`: **the reference tool, copy it** |
| React | `src/components/cards/registry.ts` | **CardRegistry**: `registerCard`, `getCardDef` |
| React | `src/components/cards/builtin/` | Built-in bodies + `index.ts` (the one place kinds are registered) |
| React | `src/components/cards/CardShell.tsx`, `EditableField.tsx` | Shared frame; commit-on-blur field |
| React | `src/stores/cards.ts` | UI mirror of the bus |
| React | `src/components/workbench/CardCanvas.tsx` | Columns + live SVG connectors |
| React | `src/components/workbench/ContextGraph.tsx`, `WorkbenchHeader.tsx` | Right rail, mode toggle |
| React | `src/lib/cardGraph.ts`, `cardData.ts` | Pure layout / pointer helpers (vitest) |

## 3. Data model

`Card.data` is free-form JSON with **one convention**: `data.args` holds the **editable inputs** of the tool call (the
engine fills it from the call arguments, long strings replaced by `[N characters]`). Everything else is output.
Fields are addressed with JSON pointers: `/args/start`, `/iso`, `/rows`.

| Field | Meaning |
| :-- | :-- |
| `kind` | Registry key on both sides (`calendar.event`, `code.diff`, `file.read`, `tool.current_time`, `tool.generic`) |
| `stale` | An upstream card changed and this card was not auto-synced (see 5) |
| `rev` | Bumped when `data` changes |
| `compact` | A small source node (a consumed utility call) |
| `instanceId` | Connector instance (Slice 5+); the card header shows its coloured pill |
| `edge.bindings` | `[{from, to}]` pointers copied upstream to downstream on change |

## 4. Tool recipe (Rust): 3 steps

```rust
impl Tool for MyTool {
    fn spec(&self) -> ToolSpec { /* as before */ }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> { /* as before */ }

    // 1. When does a call become a card?
    fn card_mode(&self) -> CardMode {
        CardMode::Always      // stateful: diff, draft, PR, message
        // CardMode::OnConsume  // read-only utility: card only if a later call uses its output
        // CardMode::Never      // default: Conductor only
    }

    // 2. (Optional) shape it. Without this you get the generic card (args + output).
    fn card(&self, i: &CardInput<'_>) -> CardDraft {
        CardDraft {
            kind: "calendar.event".into(),
            title: "Sync".into(),
            data: json!({}),                                  // outputs; data.args is added for you
            exports: vec![],                                  // values later calls may consume (3a)
            live_args: vec!["/start".into()],                 // args that stay bound to their source (3b)
            ..Default::default()
        }
    }
}
// 3. Register the tool in agent/tools.rs `registry_with`.
```

* **Exports** (`Export { pointer, value }`): "later calls that pass this exact string depend on me". A utility tool
  exports what a consumer would copy: `current_time` exports `/iso`, `read_file` exports `/path`. Generic cards export
  their output if it is 200 characters or fewer.
* **Automatic edges**: when a later call's arguments contain an export (equal, or for values of 8+ characters,
  containing it), the engine links the cards. Newest source wins; one argument is claimed by one source; values shorter
  than 4 characters never match.
* **`live_args`**: argument pointers (relative to the arguments, e.g. `/start`) that stay **live-bound**. Only an exact
  match on a live arg creates a binding; everything else is a plain (flag-only) edge.
* **Explicit dependencies**: `CardDraft.depends_on: vec![card_id]` (for example a PR card on its issue card), or the
  model passes a reserved `depends_on: ["card id"]` argument; the engine strips it before the tool runs.
* Only **executed** calls make cards. Denied, blocked or invalid calls never do. A failed stateful call gets an error
  card; a failed utility gets none.
* `ToolRisk`/approvals are unchanged: cards describe results, they never bypass the approval flow.

## 5. Sync rules (`plan_sync`, the contract)

When a card is edited (UI -> `card_edit` -> `CardBus::edit`), in one transaction:

1. The patch is applied to the card (`rev + 1`), emitted as `card:upsert` `reason: "edit"`.
2. Every downstream card is decided **once, after all its parents** (topological order, diamonds handled):
   * edge **with** bindings: bound fields are copied; the card stays fresh (`reason: "sync"`) and its own downstream
     cards are processed in turn;
   * edge **without** bindings: the card is flagged `stale` (`reason: "stale"`);
   * staleness is transitive.
3. Nothing changed (same value) means no event at all.
4. "Upstream changed" on a card clears via `card_clear_stale` (the badge button) or by dismissing the card.

There is no automatic re-run of a tool when its inputs change; a stale card tells the person, and the Conductor can be
asked to redo it.

## 6. Card recipe (React): 2 steps

```tsx
// src/components/cards/builtin/MyCard.tsx
export function MyCard({ card, edit, compact }: CardBodyProps) {
  const a = argsOf(card.data);
  return <div className="p-3"><EditableField label="Title" value={asText(a.title)} onCommit={(v) => edit("/args/title", v)} /></div>;
}
// src/components/cards/builtin/index.ts, inside registerBuiltinCards():
registerCard({ kind: "my.kind", label: "My card", icon: SomeIcon, accent: "indigo", lens: "ops", Body: MyCard });
```

Rules: render from `card.data`; write with `edit(pointer, value)` only; handle `compact`; never read the store for
card data you were given. Layout, connectors, the stale badge, the dismiss button, highlight and the sync flash come
from `CardShell`/`CardCanvas`. `lens` is `"ops"` (Connected Ops) or `"github"` (GitHub Self-Dev); a connected chain
follows its `github` member so lines are never cut between modes.

## 7. IPC reference

Commands (all take/return camelCase): `card_list(sessionId) -> {cards, edges}`, `card_edit(id, patch: {pointer: value})
-> Card[]`, `card_link(from, to, bindings?)`, `card_unlink(from, to)`, `card_clear_stale(id)`, `card_dismiss(id)`,
`card_clear(sessionId)`. `chat_reset` also clears the session's cards.

Events:

| Event | Payload |
| :-- | :-- |
| `card:upsert` | `{ card, reason: create\|source\|edit\|sync\|stale\|refresh, origin: cardId\|null }` (`origin` = the card whose edit caused a `sync`/`stale`) |
| `card:edge` | `{ op: "add"\|"remove", edge: CardEdge }` (a **CardEdge** event) |
| `card:remove` | `{ id }` |
| `card:cleared` | `{ sessionId }` |

Ordering guarantee: a source card is emitted before the card that consumed it, and the edge after both.

## 8. Layout and connectors

Columns by longest path: a card is always to the right of everything that feeds it. Each edge is a cubic bezier from the
right-centre of the source to the left-centre of the target, measured from the DOM (so it follows height changes),
gradient indigo to cyan, **dashed amber** when the target is stale, dotted when the edge has no live binding. A cyan
pulse travels along the line when an edit syncs into a card and once when a link is created.

## 9. Verify

```
cd src-tauri && cargo check --tests && cargo test --lib -- cards:: card_tools db::tests
pnpm typecheck && pnpm test && pnpm build
pnpm tauri dev      # "What time is it? Draft a 30 minute sync with sarah at that time." then edit the time card
```

## 10. Known limits (by design, for now)

* Cards appear when a tool call **finishes** (no live "running" card yet). Approval cards still handle pending writes.
* A utility call is only linked to calls in the same conversation; unconsumed utility calls from earlier messages are gone.
* Connector pills: `instanceId` is stored and carried, the pill itself lands with the Connections Hub (Slice 5+/Issue #1).
* Cards belong to the conversation (`workbench` session) and survive restarts; "Clear" / "Clear canvas" removes them.

## GitHub cards (Slice 5)
`github.issue` and `github.pr` are produced by `github_get_issue` / `github_get_pr` (`CardMode::Always`) and by the Hub's "Pin to Workbench" (`github_pin`, origin `user`). `CardDraft.instance_id` is the connector instance; `CardShell` renders its coloured pill. Both export `/url`.
