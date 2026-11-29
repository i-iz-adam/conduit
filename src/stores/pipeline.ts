import { create } from "zustand";
import { events, ipc, type AutopilotView, type IssueRun, type PreviewInfo } from "../lib/ipc";
import { useToasts } from "./toasts";

const err = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export const ACTIVE: ReadonlySet<string> = new Set(["queued", "preparing", "implementing", "verifying", "committing", "pushing", "opening_pr", "addressing"]);
export const isActive = (r: Pick<IssueRun, "phase">) => ACTIVE.has(r.phase);

interface PipelineStore {
  runs: IssueRun[];
  autopilot: AutopilotView | null;
  preview: PreviewInfo;
  /** Last agent tool per run, for the "what is it doing" line. */
  activity: Record<string, string>;
  refresh: () => Promise<void>;
  loadAutopilot: () => Promise<void>;
  assign: (issue: number, instance?: string) => Promise<IssueRun | null>;
  runForIssue: (n: number) => IssueRun | undefined;
  runForPr: (n: number) => IssueRun | undefined;
}

const EMPTY_PREVIEW: PreviewInfo = { running: false, worktreeId: null, runId: null, startedAt: null, stage: "", message: "" };

export const usePipeline = create<PipelineStore>((set, get) => ({
  runs: [],
  autopilot: null,
  preview: EMPTY_PREVIEW,
  activity: {},
  refresh: async () => {
    try {
      set({ runs: await ipc.pipelineList(), preview: await ipc.previewStatus() });
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
    }
  },
  loadAutopilot: async () => {
    try {
      set({ autopilot: await ipc.autopilotGet() });
    } catch {
      /* no workspace yet */
    }
  },
  assign: async (issue, instance) => {
    try {
      const run = await ipc.pipelineStart(issue, instance);
      set((s) => ({ runs: [run, ...s.runs.filter((r) => r.id !== run.id)] }));
      useToasts.getState().push(run.prNumber ? `Issue #${issue} already has PR #${run.prNumber}` : `Issue #${issue} assigned to Conduit`, run.prNumber ? "cyan" : "emerald");
      return run;
    } catch (e) {
      useToasts.getState().push(err(e), "rose");
      return null;
    }
  },
  runForIssue: (n) => get().runs.find((r) => r.issueNumber === n),
  runForPr: (n) => get().runs.find((r) => r.prNumber === n),
}));

export async function startPipelineEvents(): Promise<() => void> {
  void usePipeline.getState().refresh();
  void usePipeline.getState().loadAutopilot();
  const un = await Promise.all([
    events.onPipelineUpdate((run) => usePipeline.setState((s) => ({ runs: [run, ...s.runs.filter((r) => r.id !== run.id)].sort((a, b) => b.updatedAt - a.updatedAt) }))),
    events.onPipelineChanged(() => void usePipeline.getState().refresh()),
    events.onPipelineEvent((e) => {
      const name = e.event?.name;
      if (e.event?.type === "tool_call" && name) usePipeline.setState((s) => ({ activity: { ...s.activity, [e.runId]: name } }));
    }),
    events.onAutopilotStatus(() => void usePipeline.getState().loadAutopilot()),
    events.onPreviewState((preview) => usePipeline.setState({ preview })),
  ]);
  return () => un.forEach((f) => f());
}

export { err as pipelineErr };
