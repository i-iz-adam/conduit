import { useEffect, useState } from "react";
import { ipc } from "../../lib/ipc";
import { useToasts } from "../../stores/toasts";
import { connectorErr, useConnectors } from "../../stores/connectors";
import { parseRepoInput } from "./colors";
import { inputCls } from "../ui/Modal";

/** Which GitHub repo this workspace is. Detected from `git remote`; typing one overrides detection. */
export function RepoField({ workspaceId }: { workspaceId: string }) {
  const repo = useConnectors((s) => s.repo);
  const note = useConnectors((s) => s.repoNote);
  const refresh = useConnectors((s) => s.refresh);
  const push = useToasts((s) => s.push);
  const [value, setValue] = useState(repo?.slug ?? "");
  useEffect(() => setValue(repo?.slug ?? ""), [repo?.slug]);
  const parsed = parseRepoInput(value);

  const save = async (v: string | null) => {
    try {
      await ipc.workspaceRepoSet(workspaceId, v);
      await refresh();
    } catch (e) {
      push(connectorErr(e), "rose");
    }
  };

  return (
    <div className="space-y-1.5 rounded-2xl border bg-slatecard p-4">
      <div className="text-xs font-semibold text-white">Repository for this workspace</div>
      <div className="flex gap-2">
        <input value={value} onChange={(e) => setValue(e.target.value)} placeholder="owner/name" className={`${inputCls} font-mono text-xs`} />
        <button disabled={!parsed || parsed === repo?.slug} onClick={() => parsed && void save(parsed)} className="rounded-lg bg-accent px-3 text-xs font-semibold text-white disabled:opacity-40">Save</button>
        {repo?.manual && <button onClick={() => void save(null)} className="rounded-lg border px-3 text-xs text-slate-300 hover:bg-white/5">Detect again</button>}
      </div>
      <div className="font-mono text-[10px] text-slate-500">
        {repo ? (repo.manual ? "typed by you" : "detected from the git remote") : note ?? "not set"}
        {value && !parsed && <span className="text-amber-300"> · expected owner/name</span>}
      </div>
    </div>
  );
}
