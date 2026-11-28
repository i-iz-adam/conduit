import type { ComponentType } from "react";
import type { LucideIcon } from "lucide-react";
import type { Card } from "../../lib/ipc";
import type { Lens } from "../../lib/cardGraph";

/**
 * CardRegistry: the single place that maps a card `kind` (the string a Rust tool puts in `CardDraft::kind`) to the
 * React component that draws it. To add a card: write a Body component, call `registerCard` in builtin/index.ts.
 * Nothing else in the Workbench needs to change: layout, connector lines, the Context Graph, staleness badges and
 * editing all come from the engine. See docs/CARDS.md.
 */
export type Accent = "indigo" | "cyan" | "emerald" | "amber" | "rose" | "violet" | "blue";

export interface CardBodyProps {
  card: Card;
  /** Edit one field: `pointer` is a JSON pointer into `card.data`, e.g. "/args/start". Rust syncs everything downstream. */
  edit: (pointer: string, value: unknown) => void;
  /** Small linked source node: render the smallest useful view. */
  compact: boolean;
}

export interface CardDef {
  kind: string;
  label: string;
  icon: LucideIcon;
  accent: Accent;
  /** Which Workbench mode shows it. A connected chain follows its `github` member (see componentLens). */
  lens: Lens;
  Body: ComponentType<CardBodyProps>;
}

const defs = new Map<string, CardDef>();
let fallback: CardDef | null = null;

export function registerCard(def: CardDef): void {
  defs.set(def.kind, def);
}

/** The definition used for any kind nobody registered (a tool that only set `card_mode`). */
export function registerFallbackCard(def: Omit<CardDef, "kind">): void {
  fallback = { ...def, kind: "tool.generic" };
}

export function getCardDef(kind: string): CardDef {
  const d = defs.get(kind) ?? fallback;
  if (!d) throw new Error(`no card registered for "${kind}" and no fallback; call registerBuiltinCards() at startup`);
  return d;
}

export const lensOfKind = (kind: string): Lens => (defs.get(kind) ?? fallback)?.lens ?? "ops";
export const registeredKinds = (): string[] => [...defs.keys()];
