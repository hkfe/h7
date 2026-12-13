// `h7`: the terminal UI. It attaches to h7-server, starting it if needed.

import { createCliRenderer, type CliRenderer, type PasteEvent } from "@opentui/core"
import { render } from "@opentui/solid"
import { homedir } from "node:os"

import { type Args, parseArgs, USAGE } from "./args"
import { h7Home, serverAddress } from "./connection/address"
import { CLIENT_VERSION, Client } from "./connection/client"
import { connectOrStart } from "./connection/start"
import { fromTerminal } from "./input/terminal"
import { App } from "./state/app"
import type { ThemeName } from "./ui/theme"
import { view } from "./ui/view"
import { Viewport } from "./ui/viewport"

/**
 * Leaves split-footer mode cleanly, as OpenCode's mini does, then clears
 * the viewport, which OpenTUI leaves on screen. `cursorRow` is the
 * viewport row the terminal's cursor is on. OpenTUI's own clearing on
 * shutdown would clear the whole screen, history included.
 */
async function shutdown(renderer: CliRenderer, cursorRow: number) {
  if (renderer.isDestroyed) return
  if (renderer.externalOutputMode === "capture-stdout") renderer.externalOutputMode = "passthrough"
  if (renderer.screenMode === "split-footer") renderer.screenMode = "main-screen"
  renderer.destroy()
  await renderer.closed.catch(() => {})
  process.stdout.write(`${cursorRow > 0 ? `\x1b[${cursorRow}A` : ""}\r\x1b[J`)
}

async function newestChatHere(client: Client, cwd: string): Promise<string | undefined> {
  const { chats } = await client.request({ type: "chats.list", cwd, scope: "here" })
  const newest = [...chats].sort((a, b) => b.updated_at - a.updated_at)[0]
  return newest?.id
}

async function run(args: Extract<Args, { kind: "run" }>) {
  const cwd = process.cwd()
  const client = await connectOrStart({ address: serverAddress(h7Home()) })
  const app = new App(client, { cwd, version: CLIENT_VERSION, home: homedir() })
  const chatId = args.resume ?? (args.continueNewest ? await newestChatHere(client, cwd) : undefined)
  await app.open(chatId)
  if (args.pick) await app.openChatPicker()

  const renderer = await createCliRenderer({
    screenMode: "split-footer",
    footerHeight: 3,
    externalOutputMode: "capture-stdout",
    consoleMode: "disabled",
    exitOnCtrlC: false,
    useMouse: false,
    autoFocus: false,
    clearOnShutdown: false,
    targetFps: 60,
    useKittyKeyboard: { events: process.platform === "win32" },
  })
  const theme: ThemeName = renderer.themeMode === "light" ? "light" : "dark"
  let leaving = false
  const leave = async (code: number, message?: string) => {
    if (leaving) return
    leaving = true
    await app.detach()
    await shutdown(renderer, view(app, renderer.terminalWidth, renderer.terminalHeight).cursor?.[1] ?? 0)
    client.close()
    if (message) process.stderr.write(`${message}\n`)
    const id = app.session?.chat_id
    if (code === 0 && id) process.stdout.write(`To continue this chat: h7 --resume ${id}\n`)
    process.exit(code)
  }
  client.onClose(() => void leave(1, "h7: lost the connection to h7-server"))
  renderer.keyInput.on("keypress", (event) => {
    if (event.eventType === "release") return
    app.input(fromTerminal(event))
  })
  renderer.keyInput.on("paste", (event: PasteEvent) => app.pasted(new TextDecoder().decode(event.bytes)))
  app.onChange(() => {
    if (app.quit) void leave(0)
  })
  await render(() => <Viewport app={app} theme={theme} />, renderer)
}

async function stop() {
  const client = await Client.connect(serverAddress(h7Home())).catch(() => undefined)
  if (!client) return console.log("h7-server is not running")
  await client.request({ type: "server.stop" }).catch(() => {})
  client.close()
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  switch (args.kind) {
    case "help":
      return console.log(USAGE)
    case "version":
      return console.log(`h7 ${CLIENT_VERSION}`)
    case "stop":
      return stop()
    case "run":
      return run(args)
  }
}

main().catch((error: Error) => {
  process.stderr.write(`h7: ${error.message}\n`)
  process.exit(1)
})
