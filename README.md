# Tauri + React + Typescript

This template should help get you started developing with Tauri, React and Typescript in Vite.

## Recommended IDE Setup

- [VS Code](https://code.visualstudio.com/) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)

## Docs

- `docs/CARDS.md`: Reactive Card Engine (read before adding any tool or card)
- `docs/CONDUIT_ARCHITECTURE.md`, `docs/BOOTSTRAP_SELF_DEV_ROADMAP.md`: design and roadmap
- `docs/PRE_SLICE5_NOTES.md`: what the card-engine change touched and the decisions in it

## Verify

```
cd src-tauri && cargo check --tests && cargo test --lib
pnpm typecheck && pnpm test && pnpm build
pnpm tauri dev
```
