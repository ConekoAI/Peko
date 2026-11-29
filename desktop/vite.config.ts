import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { TanStackRouterVite } from "@tanstack/router-plugin/vite";
import { readFileSync } from "node:fs";
import type { Plugin } from "vite";
import { changelogSection } from "./src/lib/changelog.ts";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;

/**
 * `virtual:whats-new`: this version and its section of the repository's
 * CHANGELOG.md, read when the app is built. The whole changelog is far
 * too large to ship; "What's new" only shows the running version's notes.
 */
function whatsNew(): Plugin {
  const id = "virtual:whats-new";
  const resolved = "\0" + id;
  const root = new URL(".", import.meta.url);
  return {
    name: "peko-whats-new",
    resolveId: (source) => (source === id ? resolved : undefined),
    load(source) {
      if (source !== resolved) return undefined;
      const changelogUrl = new URL("../CHANGELOG.md", root);
      this.addWatchFile(changelogUrl.pathname);
      const { version } = JSON.parse(readFileSync(new URL("package.json", root), "utf8"));
      let notes = "";
      try {
        notes = changelogSection(readFileSync(changelogUrl, "utf8"), version);
      } catch {
        // No changelog beside the app (a copy built on its own): no notes.
      }
      return `export const version = ${JSON.stringify(version)};\nexport const notes = ${JSON.stringify(notes)};\n`;
    },
  };
}

// https://vite.dev/config/
export default defineConfig(async () => ({
  plugins: [
    // MUST come before react() — rewrites src/routeTree.gen.ts before React's HMR boundary runs.
    TanStackRouterVite({
      target: "react",
      autoCodeSplitting: false,
      routesDirectory: "./src/routes",
      generatedRouteTree: "./src/routeTree.gen.ts",
      routeFileIgnorePrefix: "-",
      quoteStyle: "single",
    }),
    react(),
    tailwindcss(),
    whatsNew(),
  ],
  // Two pages: the app, and the strip shown while a peko uses this
  // computer (runtime ADR-123).
  build: {
    rollupOptions: {
      input: {
        main: "index.html",
        "computer-strip": "computer-strip.html",
      },
    },
  },
  test: {
    globals: true,
    environment: "jsdom",
    include: ["src/__tests__/**/*.test.{ts,tsx}"],
    setupFiles: ["./src/__tests__/setup.ts"],
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
