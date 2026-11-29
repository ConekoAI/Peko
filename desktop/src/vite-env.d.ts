/// <reference types="vite/client" />

/** This build's version and its CHANGELOG.md section (vite.config.ts `whatsNew`). */
declare module "virtual:whats-new" {
  export const version: string;
  export const notes: string;
}
