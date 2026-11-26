import { create } from "zustand";

export type Tone = "indigo" | "emerald" | "cyan" | "amber" | "rose";
export interface Toast { id: number; msg: string; tone: Tone; leaving: boolean }

interface ToastState {
  toasts: Toast[];
  push: (msg: string, tone?: Tone) => void;
}

let next = 1;

export const useToasts = create<ToastState>((set) => ({
  toasts: [],
  push: (msg, tone = "indigo") => {
    const id = next++;
    set((s) => ({ toasts: [...s.toasts.slice(-3), { id, msg, tone, leaving: false }] }));
    // Same timing as the prototype: visible 2.8s, then a 260ms fade.
    setTimeout(() => set((s) => ({ toasts: s.toasts.map((t) => (t.id === id ? { ...t, leaving: true } : t)) })), 2800);
    setTimeout(() => set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })), 3060);
  },
}));
