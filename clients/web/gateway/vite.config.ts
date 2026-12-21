// `h7 web`'s gateway as one file, dist/gateway.js, with `ws` bundled in:
// the h7 executable (Bun) loads it at run time, beside dist/app/.

import { fileURLToPath } from "node:url"

import { defineConfig } from "vite"

export default defineConfig({
  root: fileURLToPath(new URL("..", import.meta.url)),
  // Not the app's: no Solid, no public folder.
  publicDir: false,
  build: {
    ssr: fileURLToPath(new URL("main.ts", import.meta.url)),
    outDir: "dist",
    // dist/app/ (the app's build) stays.
    emptyOutDir: false,
    target: "es2022",
    sourcemap: false,
    minify: false,
    rollupOptions: {
      output: { entryFileNames: "gateway.js", format: "es" },
    },
  },
  // Everything in the one file: nothing is installed beside h7.
  ssr: { noExternal: true, target: "node" },
})
