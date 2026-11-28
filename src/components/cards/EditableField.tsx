import { useEffect, useState } from "react";

/**
 * A text field that commits on blur or Enter (Escape reverts). Re-syncs when the value changes from outside, for
 * example when Rust rewrites it because an upstream card was edited.
 */
export function EditableField({ value, onCommit, mono = true, label, placeholder }: { value: string; onCommit: (v: string) => void; mono?: boolean; label?: string; placeholder?: string }) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);
  const commit = () => { if (draft !== value) onCommit(draft); };
  return (
    <label className="flex min-w-0 items-center gap-2 text-[11px]">
      {label && <span className="w-14 shrink-0 font-mono text-slate-500">{label}</span>}
      <input
        value={draft}
        placeholder={placeholder}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") (e.target as HTMLInputElement).blur();
          if (e.key === "Escape") { setDraft(value); (e.target as HTMLInputElement).blur(); }
        }}
        className={`min-w-0 flex-1 rounded-md border bg-[#13161C] px-2 py-1 text-slate-100 outline-none focus:border-indigo-500/60 ${mono ? "font-mono" : ""}`}
      />
    </label>
  );
}
