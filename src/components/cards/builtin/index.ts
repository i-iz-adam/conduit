import { CalendarClock, Clock, FileText, GitCompare, Wrench } from "lucide-react";
import { registerCard, registerFallbackCard } from "../registry";
import { CalendarEventCard } from "./CalendarEventCard";
import { CodeDiffCard } from "./CodeDiffCard";
import { CurrentTimeCard } from "./CurrentTimeCard";
import { FileReadCard } from "./FileReadCard";
import { GenericCard } from "./GenericCard";

let done = false;

/** Called once at startup (main.tsx). New card kinds are added here, and nowhere else on the React side. */
export function registerBuiltinCards(): void {
  if (done) return;
  done = true;
  registerFallbackCard({ label: "Tool", icon: Wrench, accent: "indigo", lens: "ops", Body: GenericCard });
  registerCard({ kind: "tool.current_time", label: "Time", icon: Clock, accent: "cyan", lens: "ops", Body: CurrentTimeCard });
  registerCard({ kind: "calendar.event", label: "Event draft", icon: CalendarClock, accent: "blue", lens: "ops", Body: CalendarEventCard });
  registerCard({ kind: "file.read", label: "File", icon: FileText, accent: "violet", lens: "github", Body: FileReadCard });
  registerCard({ kind: "code.diff", label: "Diff", icon: GitCompare, accent: "emerald", lens: "github", Body: CodeDiffCard });
}
