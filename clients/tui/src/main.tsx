// `h7`: the terminal UI. It links to the home's H7 0.6 server over the SDK, starting it if needed.
// On H7 0.6.0 the window is a paired client of the node, over the SDK.

import { H7Error } from "@h7/client"
import { createCliRenderer, type CliRenderer, type PasteEvent } from "@opentui/core"
import { render } from "@opentui/solid"
import { homedir } from "node:os"
import { join } from "node:path"

import { type Args, parseArgs, USAGE } from "./args"
import { runAccount, runBug } from "./bug"
import { cliStyle, errorLine, infoLine, okLine } from "./cli_style"
import { h7Home } from "./connection/address"
import { runDebug } from "./debug"
import { runExplain } from "./explain"
import { CLIENT_VERSION, versionLine } from "./version"
import { shellEnv } from "./connection/env"
import type { Server } from "./connection/port"
import { refusalText } from "./connection/refused"
import { openSdk } from "./connection/sdk/identity"
import { stopServer } from "./connection/stop"
import { installCrashHandlers, isCrashing } from "./crash"
import { crashed, failedStatus } from "./exit"
import { runDev } from "./dev"
import { rememberChat, rememberedChat } from "./dev_window"
import { runPlugin } from "./plugin"
import { runUpdate, stopWhenIdle } from "./update"
import { SYSTEM_CLIPBOARD } from "./input/clipboard"
import { fromTerminal } from "./input/terminal"
import { fileAccentStore } from "./state/accent_store"
import { App } from "./state/app"
import { Window } from "./ui/window"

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

async function run(args: Extract<Args, { kind: "run" }>) {
  // The window is drawn later: until then leaving has no screen to put back.
  let renderer: CliRenderer | undefined
  // What is typed and not sent: none until the app exists.
  let unsent = () => ""
  // An error nobody caught: recorded, the terminal put back, exit 1.
  installCrashHandlers(() => h7Home(), {
    restore: () => Promise.race([shutdown(renderer), Bun.sleep(1_000)]),
    exit: (code) => process.exit(code),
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
  const client = await openSdk(h7Home(), { log: join(h7Home(), "logs", "server.log") })
  const app = new App(client, { cwd, version: CLIENT_VERSION, home: homedir(), env: shellEnv(), accentStore: fileAccentStore(join(h7Home(), "tui", "accents.json")) })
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
    if (code === 0 && id) process.stdout.write(`To continue this chat: h7 --resume ${id}\n`)
    process.exit(code)
  }
  // Before anything is awaited: a drop while the chat opens or the window
  // starts is heard, and the window opens its thread again or leaves.
  client.onLost((stopped) => app.lost(stopped))
  client.onBack(() => void app.reconnected())
  // A refusal (client parity) is shown as the SDK words it, with its next step once,
  // and exits with its code's status (error codes spec 16).
  client.onGone((error) => {
    const refused = error instanceof H7Error ? refusalText(error) : undefined
    void leave(failedStatus(error), refused ?? `h7: lost the connection to h7-server and could not get it back: ${error.message}`)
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

async function stop(args: Extract<Args, { kind: "stop" }>) {
  // The home's 0.6 server; --when-idle waits until no thread runs a turn or waits for an answer.
  const { code, text } = args.whenIdle ? await stopWhenIdle(h7Home(), args.update) : await stopServer(h7Home())
  if (code === 0) {
    const style = cliStyle(process.stdout)
    if (text) console.log(infoLine(style, text))
    else if (style.rich) console.log(okLine(style, "Stopped h7-server"))
    return
  }
  process.stderr.write(`${errorLine(cliStyle(process.stderr), text)}\n`)
  process.exit(code)
}

async function main() {
  const args = parseArgs(process.argv.slice(2))
  switch (args.kind) {
    case "help":
      return console.log(USAGE)
    case "version":
      return console.log(versionLine())
    case "stop":
      return stop(args)
    case "plugin":
      return process.exit(await runPlugin(args.argv))
    case "update":
      return process.exit(runUpdate(args.argv))
    case "bug":
      return process.exit(await runBug(args.argv))
    case "account":
      return process.exit(runAccount(args.argv))
    case "explain":
      return process.exit(runExplain(args.argv))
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

// An error that reaches here exits with its code's status (error codes spec 16).
main().catch(async (error: unknown) => {
  const { lines, status } = crashed(error)
  const [first = "", ...rest] = lines
  process.stderr.write(`${[errorLine(cliStyle(process.stderr), first), ...rest].join("\n")}\n`)
  process.exit(status)
})
