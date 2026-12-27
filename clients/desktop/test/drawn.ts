// The window's components drawn without a browser: Solid writes them as
// HTML, and this reads it back as the nodes src/ui/copy.ts walks.
// Import it before a component: `await import("../src/ui/rows")`.

import { plugin } from "bun"
import { readFile } from "node:fs/promises"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import solid from "vite-plugin-solid"

import type { Node } from "../src/ui/copy"

type Transform = (this: unknown, source: string, id: string, options: { ssr: boolean }) => Promise<{ code: string }>

const compiler = solid({ ssr: true, hot: false }) as unknown as { transform: Transform | { handler: Transform } }
const transform = "handler" in compiler.transform ? compiler.transform.handler : compiler.transform

plugin({
  name: "solid",
  setup(build) {
    build.onLoad({ filter: /[\\/]clients[\\/]desktop[\\/]src[\\/].*\.tsx$/ }, async ({ path }) => {
      const made = await transform.call({}, await readFile(path, "utf8"), path.replaceAll("\\", "/"), { ssr: true })
      return { contents: made.code, loader: "ts" }
    })
  },
})

/** Elements that have no end. */
const ALONE = new Set(["br", "hr", "input", "img"])
const NAMED: Record<string, string> = { amp: "&", lt: "<", gt: ">", quot: '"' }
const plain = (text: string) => text.replace(/&(?:#(\d+)|(amp|lt|gt|quot));/g, (_, code, name) => (code ? String.fromCodePoint(Number(code)) : NAMED[name]!))

/** HTML as Solid writes it: every tag is closed. */
export function nodes(html: string): Node {
  const root: Node[] = []
  const open: { name: string; children: Node[] }[] = [{ name: "", children: root }]
  // A tag, a comment (Solid's own marks), or text.
  for (const [all, end, name, attributes, text] of html.matchAll(/<!--[\s\S]*?-->|<(\/?)([a-zA-Z][\w-]*)((?:\s+[^\s=>\/]+(?:="[^"]*")?)*)\s*\/?>|([^<]+)/g)) {
    const into = open.at(-1)!
    if (text !== undefined) into.children.push({ nodeType: 3, nodeName: "#text", nodeValue: plain(text), childNodes: [] })
    else if (name === undefined) continue
    else if (end) {
      if (open.pop()!.name !== name) throw new Error(`</${name}> closes <${into.name}>: ${all}`)
    } else {
      const has = new Map([...attributes!.matchAll(/([^\s=]+)(?:="([^"]*)")?/g)].map((m) => [m[1]!, plain(m[2] ?? "")]))
      const children: Node[] = []
      into.children.push({ nodeType: 1, nodeName: name.toUpperCase(), nodeValue: null, childNodes: children, getAttribute: (key) => has.get(key) ?? null })
      if (!ALONE.has(name)) open.push({ name, children })
    }
  }
  if (open.length !== 1) throw new Error(`<${open.at(-1)!.name}> stays open`)
  return { nodeType: 1, nodeName: "DIV", nodeValue: null, childNodes: root, getAttribute: () => null }
}

/** What a component asks a browser for as it is made: nothing here has a size, and no frame comes. */
const BROWSER = {
  ResizeObserver: class {
    observe() {}
    disconnect() {}
  },
  requestAnimationFrame: () => 0,
}
// Solid ends what it drew a moment later, so this one stays.
globalThis.cancelAnimationFrame ??= () => {}
const listens = { addEventListener() {}, removeEventListener() {} }

/** What `draw` makes, once, as HTML. The other tests never see the browser's names. */
export function drawn(draw: () => JSX.Element): string {
  Object.assign(globalThis, BROWSER)
  // A card takes its listener off as it ends: that is later too.
  ;(globalThis as { window?: unknown }).window ??= listens
  try {
    return renderToString(draw)
  } finally {
    for (const name of Object.keys(BROWSER)) Reflect.deleteProperty(globalThis, name)
  }
}
