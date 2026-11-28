import { create } from "zustand";
import { events, ipc } from "../lib/ipc";
import type { Card, CardEdge, CardEdgeEvent, CardUpsertEvent } from "../lib/ipc";
import { setAt } from "../lib/cardData";
import { SESSION } from "./chat";
import { useToasts } from "./toasts";

/**
 * The UI mirror of the Rust Card State Bus. Never mutate card state here on your own: call an action, Rust updates
 * SQLite and the DAG, and the `card:*` events below bring the authoritative result back.
 */
interface CardsStore {
  cards: Record<string, Card>;
  /** Creation order; upserts keep their position. */
  order: string[];
  edges: Record<string, CardEdge>;
  /** Card the Context Graph asked us to point at (flashes for ~1.6 s). */
  highlighted: string | null;
  /** edge id -> timestamp of the last sync that travelled along it (drives the connector pulse). */
  pulses: Record<string, number>;
  /** card id -> timestamp of the last automatic sync into it (drives the field flash). */
  flashes: Record<string, number>;

  load: () => Promise<void>;
  upsert: (e: CardUpsertEvent) => void;
  edge: (e: CardEdgeEvent) => void;
  remove: (id: string) => void;
  cleared: () => void;
  edit: (id: string, pointer: string, value: unknown) => Promise<void>;
  clearStale: (id: string) => Promise<void>;
  dismiss: (id: string) => Promise<void>;
  clearAll: () => Promise<void>;
  highlight: (id: string) => void;
}

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
const fail = (e: unknown) => useToasts.getState().push(err(e), "rose");
let highlightTimer: ReturnType<typeof setTimeout> | undefined;

export const useCards = create<CardsStore>((set, get) => ({
  cards: {},
  order: [],
  edges: {},
  highlighted: null,
  pulses: {},
  flashes: {},

  load: async () => {
    try {
      const snap = await ipc.cardList(SESSION);
      set({
        cards: Object.fromEntries(snap.cards.map((c) => [c.id, c])),
        order: snap.cards.map((c) => c.id),
        edges: Object.fromEntries(snap.edges.map((e) => [e.id, e])),
      });
    } catch (e) {
      fail(e);
    }
  },

  upsert: ({ card, reason, origin }) =>
    set((s) => {
      if (card.sessionId !== SESSION) return s;
      const order = s.order.includes(card.id) ? s.order : [...s.order, card.id];
      const now = Date.now();
      const synced = reason === "sync" || reason === "stale";
      const pulses = { ...s.pulses };
      if (synced && origin) for (const e of Object.values(s.edges)) if (e.to === card.id) pulses[e.id] = now;
      return {
        cards: { ...s.cards, [card.id]: card },
        order,
        pulses,
        flashes: reason === "sync" ? { ...s.flashes, [card.id]: now } : s.flashes,
      };
    }),

  edge: ({ op, edge }) =>
    set((s) => {
      if (edge.sessionId !== SESSION) return s;
      if (op === "remove") {
        const { [edge.id]: _gone, ...rest } = s.edges;
        return { edges: rest };
      }
      // A new line pulses once so it is obvious which card fed which.
      return { edges: { ...s.edges, [edge.id]: edge }, pulses: { ...s.pulses, [edge.id]: Date.now() } };
    }),

  remove: (id) =>
    set((s) => {
      const { [id]: _c, ...cards } = s.cards;
      const edges = Object.fromEntries(Object.entries(s.edges).filter(([, e]) => e.from !== id && e.to !== id));
      return { cards, edges, order: s.order.filter((x) => x !== id) };
    }),

  cleared: () => set({ cards: {}, order: [], edges: {}, highlighted: null, pulses: {}, flashes: {} }),

  edit: async (id, pointer, value) => {
    const prev = get().cards[id];
    if (!prev) return;
    // Optimistic for the edited card only, so a text field never snaps back while the IPC call is in flight.
    set((s) => ({ cards: { ...s.cards, [id]: { ...prev, data: setAt(prev.data, pointer, value) } } }));
    try {
      await ipc.cardEdit(id, { [pointer]: value });
    } catch (e) {
      set((s) => ({ cards: { ...s.cards, [id]: prev } }));
      fail(e);
    }
  },

  clearStale: async (id) => ipc.cardClearStale(id).catch(fail),
  dismiss: async (id) => ipc.cardDismiss(id).catch(fail),
  clearAll: async () => ipc.cardClear(SESSION).catch(fail),

  highlight: (id) => {
    clearTimeout(highlightTimer);
    set({ highlighted: id });
    highlightTimer = setTimeout(() => set({ highlighted: null }), 1600);
  },
}));

export async function startCardEvents(): Promise<() => void> {
  const un = await Promise.all([
    events.onCardUpsert((e) => useCards.getState().upsert(e)),
    events.onCardEdge((e) => useCards.getState().edge(e)),
    events.onCardRemove((id) => useCards.getState().remove(id)),
    events.onCardCleared((sid) => { if (sid === SESSION) useCards.getState().cleared(); }),
  ]);
  // Subscribe first, then load, so nothing emitted in between is lost (upserts are idempotent).
  await useCards.getState().load();
  return () => un.forEach((f) => f());
}
