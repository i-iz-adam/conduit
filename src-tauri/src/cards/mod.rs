//! The Reactive Card Engine (Rust half): the **Card State Bus + DAG**.
//!
//! Any tool call can become a Workbench card. Cards form a directed acyclic graph through `CardEdge`s
//! (`from` feeds `to`). The engine owns every rule about that graph; tools and the UI never touch it:
//!
//! * `types`  - `Card`, `CardEdge`, `Binding` and the `CardDraft` a tool returns.
//! * `graph`  - pure functions: JSON pointers, cycle checks, and `plan_sync` (what changes downstream when
//!              an upstream card is edited). No I/O, fully unit-tested.
//! * `bus`    - `CardBus`: persists through `Database`, emits `card:*` events to the WebView.
//! * `flow`   - `CardRun`: per agent run, decides which tool results become cards and which cards they depend on.
//!
//! Adding a new card kind never requires changes in this module: implement `Tool::card_mode` / `Tool::card`
//! (Rust) and register a component for the kind in `src/components/cards/registry.ts` (React). See docs/CARDS.md.

pub mod bus;
pub mod flow;
pub mod graph;
mod types;

pub use bus::CardBus;
pub use flow::{CardRun, CardScope};
pub use types::*;
