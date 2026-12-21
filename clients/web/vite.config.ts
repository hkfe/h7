// The browser app's build (static files in dist/) and its tests.

import solid from "vite-plugin-solid"
import { defineConfig } from "vitest/config"

export default defineConfig({
  plugins: [solid()],
  build: {
    outDir: "dist/app",
    emptyOutDir: true,
    // Served from 127.0.0.1 by `h7 web`: no CDN, no source maps to ship.
    sourcemap: false,
    target: "es2022",
  },
  test: {
    include: ["test/**/*.test.ts", "test/**/*.test.tsx"],
    // DOM tests ask for jsdom with a `// @vitest-environment jsdom` line.
    environment: "node",
  },
})
