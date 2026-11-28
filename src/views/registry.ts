import {
  LayoutGrid, Cpu, Plug, Zap, Database, Sparkles, Settings,
  type LucideIcon,
} from "lucide-react";

export type ViewId =
  | "workbench" | "director" | "connections" | "automations" | "memory" | "soul" | "settings";

export interface ViewDef {
  id: ViewId;
  title: string;      // top bar breadcrumb
  tooltip: string;
  action: string;     // top-bar primary button label (wired in later slices)
  icon: LucideIcon;
  group: "top" | "bottom";
  arrivesIn: string;  // which slice / issue makes the view real
}

export const VIEWS: ViewDef[] = [
  { id: "workbench",   title: "Workbench — Connected Ops",        tooltip: "1. Workbench (Connected Ops + GitHub Self-Dev)", action: "Replay Progression", icon: LayoutGrid, group: "top",    arrivesIn: "Slice 6: Issue-to-PR loop + PR Card" },
  { id: "director",    title: "The Director — Coding & Research", tooltip: "2. The Director (Multi-Agent Coding & Research)", action: "Run verification",   icon: Cpu,        group: "top",    arrivesIn: "Slice 6: multi-agent Director" },
  { id: "connections", title: "Connections Hub",                  tooltip: "3. Connections Hub",                              action: "Catalog",            icon: Plug,       group: "top",    arrivesIn: "Live (Slice 5: multi-instance registry + GitHub). Other connectors arrive as self-dev issues" },
  { id: "automations", title: "Automations & Pending Decisions",  tooltip: "4. Automations & Pending Decisions",              action: "Simulate Email",     icon: Zap,        group: "top",    arrivesIn: "Self-dev Issue #7" },
  { id: "memory",      title: "Memory & Smart Indexer (FTS5)",    tooltip: "5. Memory & Smart Indexer (SQLite FTS5)",         action: "Re-Index",           icon: Database,   group: "bottom", arrivesIn: "Live (Slice 4). Chat, email and issue indexing arrive with Slices 5-6" },
  { id: "soul",        title: "Soul & Skills Studio",             tooltip: "6. Soul & Skills Studio",                         action: "Pending Proposals",  icon: Sparkles,   group: "bottom", arrivesIn: "Self-dev Issue #8" },
  { id: "settings",    title: "Settings — Providers & Security",  tooltip: "7. Settings (Providers, Auto-Router & Security)", action: "Simulate 429",       icon: Settings,   group: "bottom", arrivesIn: "Slice 2: provider router + quotas" },
];

export const VIEW_BY_ID = Object.fromEntries(VIEWS.map((v) => [v.id, v])) as Record<ViewId, ViewDef>;
