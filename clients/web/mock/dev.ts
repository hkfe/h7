// `npm run dev`: the app with Vite (reloading as you edit) behind the mock
// gateway, on 127.0.0.1. Prints the link to open; nothing is opened.
//
//   npm run dev                 a demo thread
//   npm run dev -- --empty      no threads (the empty shell)
//   npm run dev -- --built      serve dist/app/ (npm run build first) instead of Vite
//   npm run dev -- --port N

import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

import { DEMO } from "./demo.ts"
import { DEFAULT_PORTS, type MockOptions, startMock, startMockOnPorts } from "./gateway.ts"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "..")
const argv = process.argv.slice(2)
const flag = (name: string) => argv.includes(name)
const portAt = argv.indexOf("--port")
// --port N takes N or fails; without it, the gateway's fallback order.
const start = (options: MockOptions) =>
  portAt >= 0 ? startMock({ ...options, port: Number(argv[portAt + 1]) }) : startMockOnPorts(DEFAULT_PORTS, options)
const script = flag("--empty") ? { cwd: DEMO.cwd, ui: DEMO.ui } : DEMO

if (flag("--built")) {
  const mock = await start({ script, root: join(root, "dist", "app"), stepMs: 250 })
  console.log(`h7 web (mock, built files): ${mock.url}`)
} else {
  const { createServer } = await import("vite")
  let handle: ((req: never, res: never) => void) | undefined
  const mock = await start({ script, stepMs: 250, fallback: (req, res) => handle?.(req as never, res as never) })
  const vite = await createServer({ root, server: { middlewareMode: true, hmr: { server: mock.server } }, appType: "spa" })
  handle = vite.middlewares as unknown as (req: never, res: never) => void
  console.log(`h7 web (mock, dev): ${mock.url}`)
}
