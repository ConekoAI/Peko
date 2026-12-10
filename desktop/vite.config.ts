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

/**
 * `npm run dev:mock` only: the pages in `src/dev/pages/`, served as the
 * app's `pekopage:` protocol serves a peko's page (`serve_page` in
 * `src-tauri/src/commands/attachments.rs`): the same policy, and the gate
 * for page sends ahead of the page's own content.
 */
function mockPages(): Plugin {
  const root = new URL(".", import.meta.url);
  const policy =
    "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; " +
    "img-src data: blob:; font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'";
  return {
    name: "peko-mock-pages",
    apply: "serve",
    configureServer(server) {
      server.middlewares.use("/mock-pekopage/", (request, response) => {
        const name = decodeURIComponent((request.url ?? "").split("?")[0]).split(/[\\/]/).pop() ?? "";
        try {
          if (!/^[\w-]+\.html$/.test(name)) throw new Error("not a page");
          const page = readFileSync(new URL(`src/dev/pages/${name}`, root), "utf8");
          const gate = readFileSync(new URL("src-tauri/src/commands/page_gate.js", root), "utf8");
          const at = /^\s*<!doctype[^>]*>/i.exec(page)?.[0].length ?? 0;
          response.setHeader("Content-Type", "text/html; charset=utf-8");
          response.setHeader("Content-Security-Policy", policy);
          response.setHeader("Cache-Control", "no-store");
          response.end(`${page.slice(0, at)}<script>${gate}</script>${page.slice(at)}`);
        } catch {
          response.statusCode = 404;
          response.end("no such page");
        }
      });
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
    // @ts-expect-error process is a nodejs global
    ...(process.env.VITE_MOCK_IPC ? [mockPages()] : []),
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
