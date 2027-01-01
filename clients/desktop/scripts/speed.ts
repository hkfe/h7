// `bun scripts/speed.ts`: how fast the window is with threads as long as
// they get, in the system's own WebKit (macOS), without a window. It builds
// dev/speed.html as the app is built, plays the page's `speed` in it, and
// prints what each part costs the main thread.

import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { build } from "vite"

const root = join(import.meta.dir, "..")
const out = mkdtempSync(join(tmpdir(), "h7-speed-"))
const only = process.argv.slice(2)
const wanted = (name: string) => only.length === 0 || only.includes(name)
const say = (what: string, of: Record<string, number>) => console.log(`${what}: ${Object.entries(of).map(([name, n]) => `${name} ${Math.round(n * 100) / 100}`).join(", ")}`)

try {
  await build({ root, logLevel: "error", build: { outDir: out, emptyOutDir: true, rollupOptions: { input: join(root, "dev/speed.html") } } })
  const server = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: (request) => new Response(Bun.file(join(out, decodeURIComponent(new URL(request.url).pathname)))) })
  try {
    /** Runs `script` in a page of its own. */
    const run = async (steps: [what: string, script: string][]) => {
      await using view = new Bun.WebView({ width: 1200, height: 900, console: (type, ...args) => type === "error" && console.error(...args) })
      await view.navigate(`http://127.0.0.1:${server.port}/dev/speed.html`)
      for (let i = 0; view.title !== "ready" && i < 600; i++) await Bun.sleep(50)
      for (const [what, script] of steps) say(what, await view.evaluate<Record<string, number>>(script))
    }
    for (const items of [5000, 20_000]) {
      if (!wanted("long")) break
      await run([
        [`open ${items} items`, `speed.open("long${items}")`],
        [`one more event after ${items}`, "speed.events()"],
        [`a page up in ${items}`, "speed.scroll()"],
        [`select all of ${items}`, "speed.selectAll()"],
      ])
    }
    for (const kind of ["answer", "code", "prose"]) {
      if (!wanted("stream") && !wanted(kind)) continue
      for (const size of [250_000, 1_000_000]) await run([["", `speed.open("live")`], [`stream ${size / 1000} KB of ${kind}, 400 characters a frame`, `speed.stream(${size}, 20, 20, "${kind}")`]])
    }
    if (wanted("agents")) await run([["open 200 subagents", `speed.open("agents200")`], ["200 subagents change in one frame", "speed.agents()"], ["one of 200 changes", "speed.agents(40, 1)"]])
    if (wanted("switches")) await run([["200 switches", "speed.switches()"]])
  } finally {
    server.stop(true)
  }
} finally {
  rmSync(out, { recursive: true, force: true })
}
