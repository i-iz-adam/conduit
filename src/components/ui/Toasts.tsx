import { useToasts, type Tone } from "../../stores/toasts";

const DOT: Record<Tone, string> = {
  indigo: "bg-indigo-400", emerald: "bg-emerald-400", cyan: "bg-cyan-400", amber: "bg-amber-400", rose: "bg-rose-400",
};

export function Toasts() {
  const toasts = useToasts((s) => s.toasts);
  return (
    <div className="pointer-events-none fixed bottom-4 right-4 z-50 flex flex-col gap-2">
      {toasts.map((t) => (
        <div
          key={t.id}
          style={t.leaving ? { opacity: 0, transition: "opacity 0.25s" } : undefined}
          className="toast-enter pointer-events-auto flex items-center gap-2 rounded-xl border bg-slatecard px-3.5 py-2.5 text-xs font-medium text-slate-100 shadow-2xl"
        >
          <span className={`h-2 w-2 shrink-0 rounded-full ${DOT[t.tone]}`} />
          <span>{t.msg}</span>
        </div>
      ))}
    </div>
  );
}
