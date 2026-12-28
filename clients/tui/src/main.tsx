// `h7`: the terminal UI. It links to the home's H7 0.6 server over the SDK, starting it if needed.
// On H7 0.6.0 the window is a paired client of the node, over the SDK.

import { H7Error } from "@h7/client"
import { createCliRenderer, type CliRenderer, type PasteEvent } from "@opentui/core"
import { render } from "@opentui/solid"
import { rmSync } from "node:fs"
import { homedir } from "node:os"
import { dirname, join } from "node:path"

import { type Args, parseArgs, USAGE } from "./args"
import { runBug } from "./bug"
import { h7Home } from "./connection/address"
import { runDebug } from "./debug"
import { CLIENT_VERSION } from "./version"
import { shellEnv } from "./connection/env"
import type { Server } from "./connection/port"
import { refusalText } from "./connection/refused"
import { endpointFor, endpointListens, openSdk } from "./connection/sdk/identity"
import { type Started, startDetached } from "./connection/start"
import { stopServer } from "./connection/stop"
import { installCrashHandlers, isCrashing } from "./crash"
import { runDev } from "./dev"
import { rememberChat, rememberedChat } from "./dev_window"
import { endOnSignals, endPlayground, enterPlayground, killStarted, makePlayground, once, playOpensWindow, runPlugin } from "./plugin"
import { runUpdate, stopWhenIdle } from "./update"
import { SYSTEM_CLIPBOARD } from "./input/clipboard"
import { fromTerminal } from "./input/terminal"
import { App } from "./state/app"
import { Window } from "./ui/window"

/** Ends the playground of `h7 plugin play`, if one is under way: `main` runs it when it fails. */
let endPlay: (() => Promise<void>) | undefined

/** Leaves the alternate screen: the terminal shows what it showed before `h7`. */
async function shutdown(renderer: CliRenderer | undefined) {
  if (!renderer || renderer.isDestroyed) return
  renderer.destroy()
  await renderer.closed.catch(() => {})
}

async function newestChatHere(client: Server, cwd: string): Promise<string | undefined> {
  const { chats } = await client.request({ type: "chats.list", cwd, scope: "here" })
  const newest = [...chats].sort((a, b) => b.updated_at - a.updated_at)[0]
  return newest?.id
}

/** How `h7 plugin play` runs the window. */
interface PlayOptions {
  /** What to do once the window is gone, before leaving: the playground goes. */
  after: () => Promise<void>
  /** Starts the server, so the playground can end one that never listened. */
  start: (path: string) => Started
  /** Where a crash is recorded: the user's home, not the playground that goes with it. */
  crashHome: string
}

async function run(args: Extract<Args, { kind: "run" }>, playground?: PlayOptions) {
  const after = playground?.after
  // The window is drawn later: until then leaving has no screen to put back.
  let renderer: CliRenderer | undefined
  // What is typed and not sent: none until the app exists.
  let unsent = () => ""
  // An error nobody caught: recorded (a playground's in the user's home,
  // as the playground goes), the terminal put back, `after` done, exit 1.
  installCrashHandlers(() => playground?.crashHome ?? h7Home(), {
    restore: () => Promise.race([shutdown(renderer), Bun.sleep(1_000)]),
    exit: (code) => void (after?.() ?? Promise.resolve()).catch(() => {}).finally(() => process.exit(code)),
    stderr: (text) => void process.stderr.write(text),
    unsent: () => unsent(),
  })
  const cwd = process.cwd()
  // H7 0.6.0: this window is a paired client of the node (Plan 12 Decision
  // 11). The first run makes and pairs the key and starts the server
  // (hidden). A drop later is the SDK's to redial; it gives up after
  // REDIALS tries. A refusal on the first dial (an old client, a key the
  // server does not admit) comes back from openSdk in the SDK's words, and
  // main prints it.
  const client = await openSdk(h7Home(), {
    log: join(h7Home(), "logs", "server.log"),
    ...(playground?.start ? { start: playground.start } : {}),
  })
  const app = new App(client, { cwd, version: CLIENT_VERSION, home: homedir(), env: shellEnv() })
  unsent = () => app.draft()
  let leaving = false
  const leave = async (code: number, message?: string) => {
    // A crash being handled leaves with 1, whatever comes next.
    if (leaving || isCrashing()) return
    leaving = true
    // The window's thread lets it go as the connection closes.
    // A message not sent yet is not lost with the window: nor other
    // threads' drafts on a quit (Ctrl+D with the shown input empty).
    const draft = app.draft()
    await shutdown(renderer)
    client.close()
    if (message) process.stderr.write(`${message}\n`)
    if (draft) process.stderr.write(`h7: not sent:\n${draft}\n`)
    const id = app.session?.chat_id
    if (after) await after().catch((error) => void process.stderr.write(`h7: ${(error as Error).message}\n`))
    else if (code === 0 && id) process.stdout.write(`To continue this chat: h7 --resume ${id}\n`)
    process.exit(code)
  }
  // Before anything is awaited: a drop while the chat opens or the window
  // starts is heard, and the window opens its thread again or leaves.
  client.onLost((stopped) => app.lost(stopped))
  client.onBack(() => void app.reconnected())
  // A refusal (client parity) is shown as the SDK words it, with its next step once.
  client.onGone((error) => {
    const refused = error instanceof H7Error ? refusalText(error) : undefined
    void leave(1, refused ?? `h7: lost the connection to h7-server and could not get it back: ${error.message}`)
  })
  const asked = args.resume ?? (args.continueNewest ? await newestChatHere(client, cwd) : undefined)
  // A dev window started again by a saved file goes back to its chat.
  const noted = asked || args.pick ? undefined : rememberedChat(h7Home(), cwd)
  if (noted) {
    // A chat that is gone (deleted, another dev home) opens a new one.
    await app.open(noted).catch(() => app.open())
  } else {
    await app.open(asked)
  }
  if (args.pick) await app.openChatPicker()
  if (leaving) return

  renderer = await createCliRenderer({
    screenMode: "alternate-screen",
    consoleMode: "disabled",
    exitOnCtrlC: false,
    useMouse: true,
    autoFocus: false,
    targetFps: 60,
    useKittyKeyboard: { events: process.platform === "win32" },
  })
  renderer.keyInput.on("keypress", (event) => {
    if (event.eventType === "release") return
    app.input(fromTerminal(event))
  })
  renderer.keyInput.on("paste", (event: PasteEvent) => app.pasted(new TextDecoder().decode(event.bytes)))
  // Where the terminal reports focus (DECSET 1004); one that does not leaves the window focused to the server.
  renderer.on("focus", () => app.focusChanged(true))
  renderer.on("blur", () => app.focusChanged(false))
  let notedChat = ""
  app.onChange(() => {
    if (app.quit) void leave(0)
    const id = app.session?.chat_id
    if (id && id !== notedChat) {
      notedChat = id
      rememberChat(h7Home(), cwd, id)
    }
  })
  await render(() => <Window app={app} clipboard={SYSTEM_CLIPBOARD} />, renderer)
}

/**
 * `h7 plugin play`: a window on a new playground (its own home and Claude
 * config folder, fake-claude and the plugin loaded as a dev folder). Its server stops and the
 * playground is deleted when the window closes.
 */
async function play(argv: string[]) {
  const ground = makePlayground(argv)
  if (typeof ground === "number") return process.exit(ground)
  const crashHome = enterPlayground(ground)
  process.chdir(ground.folder)
  // enterPlayground set H7_HOME: the endpoint is the playground's own.
  const endpoint = endpointFor(ground.home)
  let started: Started | undefined
  // Set before anything can fail: the window closing, a crash, a failed
  // start (`main`) and a signal all end the playground, once.
  const end = once(() =>
    endPlayground(ground, {
      stop: () => stopServer(ground.home),
      listening: () => endpointListens(endpoint),
      kill: () => killStarted(started, (ms) => Bun.sleep(ms)),
      remove: () => {
        // A folder that is the working directory cannot be deleted on Windows.
        process.chdir(dirname(ground.root))
        rmSync(ground.root, { recursive: true, force: true })
      },
      sleep: (ms) => Bun.sleep(ms),
      say: (text) => void process.stderr.write(`${text}\n`),
    }),
  )
  endPlay = end
  endOnSignals(end, (signal, handler) => void process.on(signal, handler), (code) => process.exit(code))
  // h7-server needs its command: with none it says so and exits.
  const start = (path: string) => (started = startDetached(path, ["serve"]))
  return run({ kind: "run", pick: false, continueNewest: false }, { after: end, start, crashHome })
}

async function stop(args: Extract<Args, { kind: "stop" }>) {
  // The home's 0.6 server; --when-idle waits until no thread runs a turn or waits for an answer.
  const { code, text } = args.whenIdle ? await stopWhenIdle(h7Home(), args.update) : await stopServer(h7Home())
  if (code === 0) {
    if (text) console.log(text)
    return
  }
  process.stderr.write(`${text}\n`)
  process.exit(code)
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  switch (args.kind) {
    case "help":
      return console.log(USAGE)
    case "version":
      return console.log(`h7 ${CLIENT_VERSION}`)
    case "stop":
      return stop(args)
    case "plugin":
      if (args.argv[0] === "play" && playOpensWindow(args.argv.slice(1))) return play(args.argv.slice(1))
      return process.exit(runPlugin(args.argv))
    case "update":
      return process.exit(runUpdate(args.argv))
    case "bug":
      return process.exit(runBug(args.argv))
    case "debug":
      return process.exit(
        await runDebug(args.argv, { onInterrupt: (stop) => void process.once("SIGINT", stop) }),
      )
    case "dev":
      return process.exit(runDev(args.argv))
    case "run":
      return run(args)
  }
}

main().catch(async (error: Error) => {
  process.stderr.write(`h7: ${error.message}\n`)
  await endPlay?.().catch(() => {})
  process.exit(1)
})
