import { create } from "zustand";
import { events, ipc } from "../lib/ipc";
import type { ApprovalRequest } from "../lib/ipc";

interface ApprovalStore {
  pending: ApprovalRequest[];
  respond: (id: string, approve: boolean, reason?: string) => Promise<void>;
}

export const useApprovals = create<ApprovalStore>((set) => ({
  pending: [],
  respond: async (id, approve, reason) => {
    // Optimistic: the resolved event confirms; if the request is already gone nothing breaks.
    set((s) => ({ pending: s.pending.filter((p) => p.id !== id) }));
    await ipc.approvalRespond(id, approve, reason).catch(() => undefined);
  },
}));

export async function startApprovalEvents(): Promise<() => void> {
  // Cards that were waiting before the UI (re)loaded.
  void ipc.approvalList().then((list) => useApprovals.setState({ pending: list })).catch(() => undefined);
  const un = await Promise.all([
    events.onApprovalRequest((r) => useApprovals.setState((s) => ({ pending: s.pending.some((p) => p.id === r.id) ? s.pending : [...s.pending, r] }))),
    events.onApprovalResolved((e) => useApprovals.setState((s) => ({ pending: s.pending.filter((p) => p.id !== e.id) }))),
  ]);
  return () => un.forEach((f) => f());
}
