// A user's hands and eyes on the app, with a real h7-server of its own, and
// fake-claude as `claude` and as `codex`. Clicks and keys
// are the system's own, never events a script makes; what is on the screen
// is found by its words.
//
// ./window.ts has the app itself, on Linux; ./view.ts has it without its
// window, on macOS. ./README.md says how to run both.

import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { linkTo, listens, pair, serve, stopServer } from "../../scripts/server"
import { fakeModels } from "../../scripts/smoke_chat"
import type { ServerLink } from "../../src/connection/link"

/** How much longer than here everything may take: a machine with many jobs needs it. */
export const PATIENCE = Number(process.env.ROBOT_PATIENCE ?? 1)
const WAIT = 10_000

/** Built programs: the server with fake-claude beside it, and the app with its driver, or the core alone. */
const SERVER = process.env.H7_SERVER
const APP = process.env.H7_APP
const DRIVER = process.env.WEBKIT_DRIVER
const CORE = process.env.H7_CORE
export const RUNS = !!SERVER && (APP ? !!DRIVER : !!CORE && process.platform === "darwin")

/** The one model that fake Codex has. */
const CODEX_MODEL = "gpt-5"

type Json = Record<string, unknown>
export interface Box {
  id: string
  title: string
  /** What it says, where that can be read. */
  text: string | undefined
  /** It asks for a folder. */
  pick: boolean
}

export async function until<T>(what: string, look: () => T | undefined | false | Promise<T | undefined | false>, ms = WAIT): Promise<T> {
  const end = Date.now() + ms * PATIENCE
  for (;;) {
    const got = await look()
    if (got !== undefined && got !== false) return got
    if (Date.now() > end) throw new Error(`not after ${(ms * PATIENCE) / 1000} s: ${what}`)
    await Bun.sleep(25)
  }
}

// What `claude` does.

const line = (value: unknown) => `${JSON.stringify(value)}\n`
let ids = 0

/** The lines of one turn of `claude`: `parts`, then its end. */
export function turn(...parts: Json[]): string {
  const init = { type: "system", subtype: "init", cwd: "/", session_id: "chat", tools: ["Bash"], model: "claude-opus-5-6", permissionMode: "default" }
  return [init, ...parts, { type: "result", subtype: "success", is_error: false, result: "done", session_id: "chat", usage: { input_tokens: 10, output_tokens: 5 } }].map(line).join("")
}
export const says = (text: string): Json => ({ type: "assistant", message: { id: `m${++ids}`, role: "assistant", content: [{ type: "text", text }] }, session_id: "chat" })
/** `claude` asks before it runs `command`. */
export const asksToRun = (request_id: string, command: string): Json => ({
  type: "control_request",
  request_id,
  request: { subtype: "can_use_tool", tool_name: "Bash", tool_use_id: `t-${request_id}`, input: { command }, permission_suggestions: [{ type: "addRules", rules: [{ toolName: "Bash", ruleContent: command }], behavior: "allow", destination: "localSettings" }] },
})
export const asksUser = (request_id: string, ...questions: Json[]): Json => ({
  type: "control_request",
  request_id,
  request: { subtype: "can_use_tool", tool_name: "AskUserQuestion", tool_use_id: `t-${request_id}`, input: { questions } },
})

// The machine: a temporary home, its folders and chats.

export class World {
  readonly temp = realpathSync.native(mkdtempSync(join(tmpdir(), "h7r-")))
  readonly home = join(this.temp, "h7")
  readonly env: Record<string, string | undefined>
  readonly apps: Robot[] = []
  private terminal: ServerLink | undefined

  constructor(private readonly agents: { codex?: boolean } = {}) {
    const { codex = false } = agents
    const fake = join(dirname(SERVER!), "fake-claude")
    if (!existsSync(fake)) throw new Error(`no ${fake}`)
    for (const dir of ["h7", "claude", "codex", "tmp"]) mkdirSync(join(this.temp, dir))
    fakeModels(this.home)
    const model = { id: CODEX_MODEL, model: CODEX_MODEL, displayName: "GPT-5", description: "For most work", isDefault: true, hidden: false, defaultReasoningEffort: "medium", supportedReasoningEfforts: [{ reasoningEffort: "medium", description: "" }] }
    if (codex) writeFileSync(join(this.home, "fake-codex.models.json"), JSON.stringify({ data: [model] }))
    writeFileSync(join(this.home, "config.toml"), `[backends.claude]\nprogram = ${JSON.stringify(fake)}\n${codex ? `[backends.codex]\nenabled = true\nprogram = ${JSON.stringify(join(this.temp, "codex-cli"))}\n` : ""}`)
    const at = (name: string) => join(this.temp, name)
    // It tells Claude's version, as it cannot know whom it stands in for.
    writeFileSync(at("codex-cli"), `#!/bin/sh\n[ "$1" = --version ] && exec echo "codex-cli 0.178.0"\nexec '${fake}' "$@"\n`, { mode: 0o755 })
    this.env = { ...process.env, H7_HOME: this.home, H7_LOCK_DIR: at("locks"), CLAUDE_CONFIG_DIR: at("claude"), CODEX_HOME: at("codex"), H7_DISCORD_IPC: at("no-discord"), H7_NOTIFY_SINK: at("notes.jsonl"), H7_TEST_MEMORY: "normal", H7_SERVER: at("h7-server"), VIRTUAL_ENV: undefined }
    // The app starts a server on the one port that servers share too: here only on the home's pipe.
    writeFileSync(at("h7-server"), `#!/bin/sh\ncase "$1" in serve) exec '${SERVER}' ${serve(this.home).join(" ")} ;; esac\nexec '${SERVER}' "$@"\n`, { mode: 0o755 })
  }

  /** A folder where `claude` does `turns`, one for each message. */
  folder(name: string, ...turns: string[]): string {
    const folder = join(this.temp, name)
    mkdirSync(folder, { recursive: true })
    writeFileSync(join(folder, "fake-claude.jsonl"), turns.join(""))
    return folder
  }

  /** Another client of the same server, as a terminal window is; it starts the server first. */
  private async other(): Promise<ServerLink> {
    if (this.terminal) return this.terminal
    if (!(await listens(this.home))) {
      await pair(SERVER!, this.home, "terminal")
      await this.startServer()
    }
    const link = (this.terminal = await linkTo(this.home, "terminal"))
    // The server asks Codex for its models as it starts, and offers it after that.
    if (this.agents.codex) await until("the server to offer Codex", () => link.catalog.models({ provider: "codex" }).length > 0, 30_000)
    return link
  }

  /** A thread in `folder`, begun in the terminal, so that the app lists it; with Codex if `codex`. */
  async thread(folder: string, title: string, { codex = false } = {}): Promise<void> {
    const other = await this.other()
    const { session } = await other.request({ type: "session.open", cwd: folder })
    await other.request({ type: "command.run", cwd: folder, name: "rename", args: title, session_id: session.session_id })
    if (codex) await other.select(session.session_id, { provider: "codex", model: CODEX_MODEL, options: {} })
  }

  /** What the terminal calls its threads. */
  async titles(): Promise<string[]> {
    return (await (await this.other()).request({ type: "sessions.list" })).sessions.map((one) => one.title)
  }

  /** What `claude` in `folder` was sent, a JSON line each. */
  sent(folder: string, agent: "claude" | "codex" = "claude"): Json[] {
    const log = join(folder, `fake-${agent}.log`)
    if (!existsSync(log)) return []
    return readFileSync(log, "utf8").split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l) as Json)
  }

  /** All that `claude` in `folder` wrote down, how it was started too. */
  log(folder: string): string {
    const log = join(folder, "fake-claude.log")
    return existsSync(log) ? readFileSync(log, "utf8") : ""
  }

  /** The messages the user wrote, as `claude` in `folder` got them. */
  messages(folder: string): string[] {
    return this.sent(folder).filter((l) => l.type === "user").map((l) => {
      const { content } = l.message as { content: string | { type: string; text?: string }[] }
      return typeof content === "string" ? content : content.map((c) => c.text ?? `[${c.type}]`).join("")
    })
  }

  /** What `claude` was answered to `request`. */
  answered(folder: string, request: string): Json | undefined {
    const found = this.sent(folder).find((l) => l.type === "control_response" && (l.response as Json).request_id === request)
    return found && ((found.response as Json).response as Json)
  }

  has(folder: string, name: string): boolean {
    return existsSync(join(folder, name))
  }

  /** A file of the home; empty if it is not there. */
  read(name: string): string {
    const file = join(this.home, name)
    return existsSync(file) ? readFileSync(file, "utf8") : ""
  }

  /** The app, opened. */
  async open(size?: { width: number; height: number }): Promise<Robot> {
    await this.other()
    const robot = await Robot.start(this, size)
    this.apps.push(robot)
    return robot
  }

  /** Someone starts the server. The app may have, as it reconnects. */
  async startServer() {
    if (await listens(this.home)) return
    Bun.spawn([SERVER!, ...serve(this.home)], { cwd: this.temp, env: this.env, stdio: ["ignore", "ignore", "ignore"] }).unref()
    await until("the server to listen", () => listens(this.home))
  }

  /** `h7 stop`: only the server of this home, asked by the terminal, as the app has one link. Done once it has ended. */
  async stopServer() {
    if (await listens(this.home)) {
      await (await this.other()).stopServer(false)
      await until("the server to stop listening", async () => !(await listens(this.home)))
    }
    this.terminal?.close()
    this.terminal = undefined
    await stopServer(this.home, WAIT * PATIENCE)
  }

  /** Stops the server and starts it again, as an update does: the app waits for one, and starts none itself. */
  async restartServer() {
    await this.stopServer()
    await this.startServer()
  }

  async end() {
    for (const app of this.apps) await app.quit()
    await this.stopServer()
    rmSync(this.temp, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 })
  }
}

// The app.

/** What the page is given to tell the robot what the user sees. */
export const EYES = `(() => {
  window.robotErrors = []
  // Not an error: the browser says a size is looked at a frame later.
  const later = /^ResizeObserver loop/
  addEventListener("error", (e) => later.test(e.message) || robotErrors.push(String(e.error?.stack ?? e.message)))
  addEventListener("unhandledrejection", (e) => robotErrors.push("unhandled: " + String(e.reason?.stack ?? e.reason?.message ?? e.reason)))
  addEventListener("securitypolicyviolation", (e) => robotErrors.push("the page's security policy refused " + e.violatedDirective + " " + e.blockedURI))
  // What the user sees: elements in sight, on top, by their words or name.
  const words = (e) => (e.getAttribute("aria-label") ?? e.innerText ?? "").replace(/\\s+/g, " ").trim()
  const seen = (e) => {
    const r = e.getBoundingClientRect()
    if (r.width < 1 || r.height < 1 || !e.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return
    const x = Math.max(r.left, Math.min(r.left + r.width / 2, innerWidth - 1)), y = r.top + r.height / 2
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return
    const top = document.elementFromPoint(x, y)
    return top && (e.contains(top) || top.contains(e)) ? { x, y } : undefined
  }
  window.robotFind = (what, selector) => {
    const all = [...document.querySelectorAll(selector ?? 'button, a, [role="button"], [role="option"], [role="menuitem"], [role="menuitemradio"], [role="tab"], [role="treeitem"], input, textarea, summary')]
    const is = (e, exact) => { const w = words(e); const p = e.innerText?.replace(/\\s+/g, " ").trim() ?? ""; return exact ? w === what || p === what : w.includes(what) || p.includes(what) }
    const found = what === "" ? all : all.filter((e) => is(e, true)).concat(all.filter((e) => is(e, false)))
    for (const e of found) { const at = seen(e); if (at) return { ...at, off: e.disabled === true || e.getAttribute("aria-disabled") === "true" } }
    return found.length ? { hidden: true } : undefined
  }
})()`

export interface Size {
  width: number
  height: number
}

/** The app as it runs: what a user can do to it, and see. */
export interface Body {
  /** The links it opened in the browser; none where that cannot be told. */
  readonly opened: string[] | undefined
  evaluate<T>(script: string): Promise<T>
  click(x: number, y: number): Promise<void>
  press(key: string, modifiers: Modifier[]): Promise<void>
  picture(): Promise<Uint8Array>
  /** The system's boxes on the screen. */
  boxes(): Promise<Box[]>
  /** A yes or no; for a folder its path, or null. */
  answer(box: Box, answer: boolean | string | null): Promise<void>
  close(): Promise<void>
}

export type Modifier = "Control" | "Shift" | "Alt" | "Meta"

/** What opens a thread. */
const OPENS = ".sidebar button, .sidebar [role=treeitem]"

export class Robot {
  closed = false

  private constructor(readonly world: World, readonly body: Body) {}

  static async start(world: World, size: Partial<Size> = {}): Promise<Robot> {
    const { width = 1200, height = 800 } = size
    const body = APP ? await (await import("./window")).appBody(world, APP, DRIVER!, { width, height }) : await (await import("./view")).viewBody(world, CORE!, { width, height })
    return new Robot(world, body)
  }

  // Eyes.

  /** All the words on the screen. */
  screen(): Promise<string> {
    return this.body.evaluate<string>("document.body.innerText")
  }

  /** Waits until `text` is on the screen. */
  async sees(text: string, ms = WAIT): Promise<void> {
    await until(`"${text}" on the screen`, async () => (await this.screen()).includes(text), ms).catch(async (error: Error) => {
      throw new Error(`${error.message}\nThe screen says:\n${await this.screen()}`)
    })
  }

  async seesNo(text: string, ms = WAIT): Promise<void> {
    await until(`"${text}" gone from the screen`, async () => !(await this.screen()).includes(text), ms)
  }

  /** What is written in the message box. */
  written(): Promise<string> {
    return this.body.evaluate<string>(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ""`)
  }

  count(selector: string): Promise<number> {
    return this.body.evaluate<number>(`document.querySelectorAll(${JSON.stringify(selector)}).length`)
  }

  /** What broke in the page. */
  errors(): Promise<string[]> {
    return this.body.evaluate<string[]>("window.robotErrors")
  }

  async picture(file: string) {
    await Bun.write(file, await this.body.picture())
  }

  // Hands.

  /** Clicks what says `what`, once it is in sight and takes a click. */
  async click(what: string, selector?: string): Promise<void> {
    let last: unknown
    const at = await until(`something to click that says "${what}"`, async () => {
      const found = (last = await this.body.evaluate<{ x: number; y: number; off?: boolean; hidden?: boolean } | undefined>(`robotFind(${JSON.stringify(what)}, ${JSON.stringify(selector)})`))
      return found && !found.hidden && !found.off ? found : undefined
    }).catch(async (error: Error) => {
      throw new Error(`${error.message} (last: ${JSON.stringify(last)})\nThe screen says:\n${await this.screen()}`)
    })
    await this.body.click(at.x, at.y)
  }

  /** Types where the caret is, a key at a time, as a hand does. */
  async types(text: string): Promise<void> {
    for (const key of text) await this.press(key)
  }

  /** Presses a key: a character, or one by its name (`KEYS` in ./view.ts and ./window.ts). */
  press(key: string, ...modifiers: Modifier[]): Promise<void> {
    return this.body.press(key, modifiers)
  }

  /** Opens the thread `title` from the sidebar and waits until it is there. */
  async opens(title: string): Promise<void> {
    await this.click(title, OPENS)
    await until(`the thread "${title}"`, () => this.body.evaluate<boolean>(`[...document.querySelectorAll('.title, [aria-current="true"], [aria-selected="true"]')].some((e) => e.innerText.includes(${JSON.stringify(title)}))`))
    // Enter before that sends nothing, and says so: a hand is too slow for it, this is not.
    await this.seesNo(`Opening ${title}`)
  }

  /** Starts a thread in `folder`, picked in the system's box. */
  async newThread(folder: string): Promise<void> {
    await this.click("New thread")
    await this.click("", ".folder-name")
    await this.click("Another folder…")
    await this.answers(folder)
    await until("the folder to be the new thread's", async () => (await this.screen()).includes(folder.split("/").at(-1)!))
  }

  /** Writes `text` in the message box, once it takes any: not while a thread is started. */
  async write(text: string): Promise<void> {
    await this.click("", 'textarea[aria-label="Message"]:not([readonly])')
    await this.types(text)
  }

  /** Writes `text` in the message box and sends it. */
  async sends(text: string): Promise<void> {
    await this.write(text)
    await this.press("Enter")
  }

  // The system's boxes.

  /** The box that is up, once there is one. */
  box(): Promise<Box> {
    return until("a box of the system", async () => (await this.body.boxes())[0]).catch(async (error: Error) => {
      throw new Error(`${error.message}\nThe screen says:\n${await this.screen()}`)
    })
  }

  /** Answers the box that is up as a user who reads it: a yes in its first second does not count, unless `early`. */
  async answers(answer: boolean | string | null, { early = false } = {}): Promise<Box> {
    const box = await this.box()
    if (answer === true && !early) await Bun.sleep(1100)
    await this.body.answer(box, answer)
    return box
  }

  /** Closes the window; the server goes on. */
  async quit() {
    if (this.closed) return
    this.closed = true
    await this.body.close()
  }
}
