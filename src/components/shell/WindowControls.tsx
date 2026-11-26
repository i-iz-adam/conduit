import { getCurrentWindow } from "@tauri-apps/api/window";

// Prototype: three 12px dots, #FF5F56 / #FFBD2E / #27C93F, 1px white/10 border, gap-1.5.
const DOTS = [
  { label: "Close", color: "#FF5F56", run: () => getCurrentWindow().close() },
  { label: "Minimize", color: "#FFBD2E", run: () => getCurrentWindow().minimize() },
  { label: "Maximize / restore", color: "#27C93F", run: () => getCurrentWindow().toggleMaximize() },
] as const;

export function WindowControls() {
  return (
    <div className="flex shrink-0 items-center gap-1.5" aria-label="Window controls">
      {DOTS.map((d) => (
        <button
          key={d.label}
          title={d.label}
          aria-label={d.label}
          onClick={() => void d.run()}
          style={{ backgroundColor: d.color }}
          className="h-3 w-3 rounded-full border border-white/10 transition-[filter] hover:brightness-125"
        />
      ))}
    </div>
  );
}
