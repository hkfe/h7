// The page's bundle, dist/: Tauri embeds it in the app.

import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"

import { defineConfig } from "vite"
import solid from "vite-plugin-solid"

import { workspaceVersion } from "./scripts/version.ts"

const cargoToml = fileURLToPath(new URL("../../Cargo.toml", import.meta.url))

export default defineConfig({
  plugins: [solid()],
  clearScreen: false,
  // CLIENT_VERSION in src/connection/client.ts.
  define: { "process.env.H7_BUILD_VERSION": JSON.stringify(workspaceVersion(readFileSync(cargoToml, "utf8"))) },
  // Tauri waits for this address (devUrl in src-tauri/tauri.conf.json).
  server: { host: "127.0.0.1", port: 5177, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  // Nothing inlined: the page's security policy lets fonts come from files only, not from data: addresses.
  build: { outDir: "dist", emptyOutDir: true, target: "es2022", assetsInlineLimit: 0 },
})
