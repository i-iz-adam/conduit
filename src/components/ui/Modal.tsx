import type { ReactNode } from "react";

export function Modal({ title, onClose, children, wide, xl }: { title: string; onClose: () => void; children: ReactNode; wide?: boolean; xl?: boolean }) {
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className={`toast-enter w-full ${xl ? "max-w-3xl" : wide ? "max-w-lg" : "max-w-md"} overflow-hidden rounded-2xl border bg-slatecard shadow-2xl`}>
        <div className="flex items-center justify-between border-b bg-[#181C24] px-5 py-3.5">
          <span className="text-sm font-semibold text-white">{title}</span>
          <button onClick={onClose} className="text-sm text-slate-400 hover:text-white" aria-label="Close">✕</button>
        </div>
        {children}
      </div>
    </div>
  );
}

export const inputCls = "w-full rounded-lg border bg-obsidian px-2.5 py-2 text-slate-100 outline-none focus:border-indigo-500/60";
export const labelCls = "mb-1 block font-mono text-[11px] text-slate-400";
