// The app without its window: the built page (dist/) in bun's web view, the
// system's WebKit on macOS, and the Rust core as src-tauri/examples/core.rs
// has it. Left out are Tauri and the system's dialogs: the core asks here.

import { readFileSync } from "node:fs"
import { join } from "node:path"

import { type Body, type Box, EYES, type Size, type World } from "./robot"

const ROOT = join(import.meta.dir, "../..")
const DIST = join(ROOT, "dist")

/**
 * What the system calls these keys. By their names bun's web view runs an
 * editing command in place of a press, and the page hears of no key.
 */
const KEYS: Record<string, string> = { Enter: "\r", Tab: "\t", Backspace: "\x7f", ArrowUp: "\uF700", ArrowDown: "\uF701", ArrowLeft: "\uF702", ArrowRight: "\uF703", F1: "\uF704" }

/** Tauri's side of the page: calls go to the core over a socket. */
export const SHIM = `(() => {
  const callbacks = new Map(), calls = new Map(), early = []
  let last = 0
  const socket = new WebSocket("ws://" + location.host + "/core")
  socket.onopen = () => { for (const text of early.splice(0)) socket.send(text) }
  const indexes = new Map()
  socket.onmessage = ({ data }) => {
    const line = JSON.parse(data)
    if (line.channel !== undefined) {
      const index = indexes.get(line.channel) ?? 0
      indexes.set(line.channel, index + 1)
      return callbacks.get(line.channel)?.({ index, message: line.message })
    }
    const call = calls.get(line.call)
    calls.delete(line.call)
    if ("error" in line) call?.reject(line.error)
    else call?.resolve(line.ok)
  }
  window.__TAURI_INTERNALS__ = {
    transformCallback: (callback) => (callbacks.set(++last, callback), last),
    unregisterCallback: (id) => callbacks.delete(id),
    invoke: (cmd, args = {}) => new Promise((resolve, reject) => {
      calls.set(++last, { resolve, reject })
      const text = JSON.stringify({ call: last, cmd, args })
      if (socket.readyState === 1) socket.send(text)
      else early.push(text)
    }),
  }
})()`

export async function viewBody(world: World, core: string, { width, height }: Size): Promise<Body> {
  const program = Bun.spawn([core], { env: world.env as Record<string, string>, stdin: "pipe", stdout: "pipe", stderr: "inherit" })
  const tell = (text: string) => {
    program.stdin.write(`${text}\n`)
    program.stdin.flush()
  }
  let page: ((text: string) => void) | undefined
  let closed = false
  const conf = JSON.parse(readFileSync(join(ROOT, "src-tauri/tauri.conf.json"), "utf8")) as { app: { security: { csp: string } } }
  const web = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch(request, server) {
      const { pathname } = new URL(request.url)
      if (pathname === "/core") return server.upgrade(request) ? undefined : new Response("no", { status: 400 })
      if (pathname === "/robot.js") return new Response(`${SHIM};\n${EYES}`, { headers: { "content-type": "text/javascript" } })
      if (pathname !== "/") return new Response(Bun.file(join(DIST, decodeURIComponent(pathname))))
      // The app's own policy, and the robot's socket.
      const csp = conf.app.security.csp.replace("connect-src", `connect-src ws://127.0.0.1:${server.port}`)
      const html = readFileSync(join(DIST, "index.html"), "utf8").replace("<head>", '<head><script src="/robot.js"></script>')
      return new Response(html, { headers: { "content-type": "text/html", "content-security-policy": csp } })
    },
    websocket: {
      maxPayloadLength: 256 * 1024 * 1024,
      open: (ws) => void (page = (text) => void ws.send(text)),
      message: (_, text) => tell(String(text)),
      // The page went or loads again: what the app does then.
      close: () => void (closed || tell('{"page":"gone"}')),
    },
  })
  const boxes: Box[] = []
  const opened: string[] = []
  const listen = async () => {
    const decoder = new TextDecoder()
    let rest = ""
    for await (const piece of program.stdout) {
      const lines = (rest + decoder.decode(piece, { stream: true })).split("\n")
      rest = lines.pop()!
      for (const text of lines) {
        const said = JSON.parse(text) as Record<string, unknown>
        if (said.box !== undefined) boxes.push({ id: String(said.box), title: (said.title as string) ?? "", text: said.text as string | undefined, pick: said.pick === true })
        else if (said.opened !== undefined) opened.push(said.opened as string)
        else page?.(text)
      }
    }
  }
  void listen()
  const view = new Bun.WebView({ width, height })
  await view.navigate(`http://127.0.0.1:${web.port}/`)
  return {
    opened,
    evaluate: (script) => view.evaluate(script),
    click: (x, y) => view.click(x, y),
    async press(key, modifiers) {
      await view.press(KEYS[key] ?? key, { modifiers })
      // It has no answer of its own: this comes after it.
      await view.evaluate("0")
    },
    picture: async () => new Uint8Array(await (await view.screenshot()).arrayBuffer()),
    boxes: async () => [...boxes],
    async answer({ id }, answer) {
      boxes.splice(boxes.findIndex((box) => box.id === id), 1)
      tell(JSON.stringify(typeof answer === "boolean" ? { box: Number(id), yes: answer } : { box: Number(id), folder: answer }))
    },
    async close() {
      closed = true
      view.close()
      program.stdin.end()
      await program.exited
      web.stop(true)
    },
  }
}
