// `bun run dev:mock`: the TUI's window against the in-memory mock server,
// with no H7 server and no Claude: for working on how the window looks.

import { createCliRenderer, type PasteEvent } from "@opentui/core"
import { render } from "@opentui/solid"
import { join } from "node:path"

import { SYSTEM_CLIPBOARD } from "../src/input/clipboard"
import { fromTerminal } from "../src/input/terminal"
import { App } from "../src/state/app"
import { Window } from "../src/ui/window"
import { MockServer, type Script } from "./server"

const file = process.argv[2] ?? join(import.meta.dir, "sessions", "demo.json")
const script = (await Bun.file(file).json()) as Script
const server = new MockServer(script, { stepDelay: 60 })
await server.listen()
const client = await server.connect()
const app = new App(client, { cwd: process.cwd(), version: "dev" })
await app.open()
const renderer = await createCliRenderer({ screenMode: "alternate-screen", consoleMode: "disabled", exitOnCtrlC: false, useMouse: true, autoFocus: false, targetFps: 60 })
renderer.keyInput.on("keypress", (event) => {
  if (event.eventType !== "release") app.input(fromTerminal(event))
})
renderer.keyInput.on("paste", (event: PasteEvent) => app.pasted(new TextDecoder().decode(event.bytes)))
app.onChange(() => {
  if (!app.quit) return
  renderer.destroy()
  client.close()
  void server.close().then(() => process.exit(0))
})
await render(() => <Window app={app} clipboard={SYSTEM_CLIPBOARD} />, renderer)
