import { defineConfig } from "vitest/config";

// Pure TypeScript logic only (graph layout, pointers); components are verified by `pnpm typecheck` and `pnpm tauri dev`.
export default defineConfig({ test: { environment: "node", include: ["src/**/*.test.{ts,tsx}"] } });
