// The page's code against the real h7-server, with fake-claude as `claude`,
// and without the core's gate (src-tauri/src/wire/), which has its own tests.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import type { Conn } from "@h7/client"

import { coreOf, listens, pair, serve } from "../scripts/server"
import { fakeModels, smokeChat } from "../scripts/smoke_chat"
import type { ServerLink } from "../src/connection/link"
import { connectWire } from "../src/connection/wire"
import type { Decision } from "../src/model"
import { ANSWER, smoke, SMOKE_CHAT, SMOKE_MESSAGE, WRITTEN } from "../src/smoke"
import { App } from "../src/state/app"
import { pictured } from "../src/state/attachments"
import { agentOutcome, callState, launched, pendingCalls } from "../src/state/calls"
import { type Approval, approvalOptions, type Asking } from "../src/state/cards"
import { effortRows, pickModel } from "../src/state/models"
import { PluginKeys } from "../src/state/plugin_keys"
import type { Target } from "../src/state/session"
import { taskList } from "../src/state/tasks"
import { OWN_KEYS } from "../src/ui/keys"
import type { Item, Transcript } from "../src/view/transcript"
import { noNative } from "./sdk_fakes"

const SERVER = process.env.H7_SERVER
/** After this long the server has written what it was told. */
const KEPT_MS = 1500
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "backends", "claude", "tests", "fixtures")
const exe = process.platform === "win32" ? ".exe" : ""

/** Waits longer than the unit tests do: a real process answers. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 20_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

/** A window's connection, which a test can cut around a call to the server. */
class Wire {
  /** The next call of `method` is the last thing before the cut: `lost` never gets to the server, `unanswered` gets no reply. */
  next: { method: string; fate: "lost" | "unanswered" } | undefined

  take(conn: Conn) {
    const { send } = conn
    conn.send = async (env) => {
      // A call's payload begins with the method's name.
      const { method } = this.next ?? { method: "" }
      const cut = this.next && env.kind === "call" && Buffer.from(env.payload).subarray(0, method.length + 2).equals(Buffer.from([10, method.length, ...Buffer.from(method)])) ? this.next.fate : undefined
      if (cut !== "lost") await send.call(conn, env)
      if (!cut) return
      this.next = undefined
      await conn.close()
    }
  }
}

/** What Claude was told of a call it asked about. */
interface Told {
  behavior: "allow" | "deny"
  message?: string
  updatedInput?: Record<string, unknown>
}

/** A temporary home, the servers started on it, and a folder for chats. */
class Stage {
  private readonly temp = mkdtempSync(join(tmpdir(), "h7-desktop-e2e-"))
  readonly home = join(this.temp, "h7")
  readonly cwd = realpathSync.native(this.folder("chat"))
  /** `CLAUDE_CONFIG_DIR`. */
  readonly claude = this.folder("claude")
  readonly servers: ReturnType<typeof Bun.spawn>[] = []
  private readonly links: ServerLink[] = []
  /** The connection of the window `asked` makes. */
  readonly wire = new Wire()
  /** A client of its own for each window; the server reads their names as it starts. */
  private readonly names = ["one", "two", "three", "four", "five", "six"]
  private readonly free = [...this.names]
  /** A window that finds no server starts one, as the core does for its first link. */
  private starting: Promise<void> | undefined

  constructor() {
    const fake = join(dirname(SERVER!), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)
    this.folder("codex")
    mkdirSync(this.home)
    fakeModels(this.home)
    writeFileSync(join(this.home, "config.toml"), `[backends.claude]\nprogram = ${JSON.stringify(fake)}\n`)
    // A plugin may read only a folder in this list. The git plugin says so in the chat, whenever it gets to it: not in the middle of a test.
    writeFileSync(join(this.home, "workspaces.toml"), `[workspaces]\nstage = ${JSON.stringify(realpathSync.native(this.temp))}\n`)
  }

  /** A second login of Claude Code called Work, both signed in; before the server starts. Returns its folder. */
  work(id: string): string {
    const folder = join(this.home, "accounts", id)
    mkdirSync(folder, { recursive: true })
    writeFileSync(join(folder, ".h7-account"), id)
    for (const login of [this.claude, folder]) writeFileSync(join(login, "fake-claude.signed-in"), "")
    const q = JSON.stringify
    writeFileSync(join(this.home, "accounts.toml"), `version = 1\nhome = ${q(realpathSync.native(this.home))}\n[main]\nclaude = ${q(this.claude)}\n[[account]]\nid = ${q(id)}\nname = "Work"\nfolder = ${q(realpathSync.native(folder))}\nmade_by_h7 = true\nready = true\nlogin = 1\n`)
    return folder
  }

  /** Starts the server and waits until it listens. */
  start(): Promise<void> {
    this.starting ??= (async () => {
      if (this.servers.length === 0) for (const name of this.names) await pair(SERVER!, this.home, name)
      const at = (name: string) => join(this.temp, name)
      const env = { ...process.env, H7_HOME: this.home, H7_LOCK_DIR: at("locks"), CLAUDE_CONFIG_DIR: this.claude, CODEX_HOME: at("codex"), H7_DISCORD_IPC: at("no-discord"), H7_NOTIFY_SINK: at("notes.jsonl"), H7_TEST_MEMORY: "normal" }
      this.servers.push(Bun.spawn([SERVER!, ...serve(this.home)], { env, stdio: ["ignore", "ignore", "ignore"], windowsHide: true }))
      const deadline = Date.now() + 20_000
      while (!(await listens(this.home))) {
        if (Date.now() > deadline) throw new Error("h7-server does not listen")
        await Bun.sleep(50)
      }
    })()
    return this.starting
  }

  /** A link of its own. `wire` gets each of its connections. */
  async other(wire?: Wire): Promise<ServerLink> {
    await this.start()
    const link = await connectWire(coreOf(this.home, this.free.shift(), (conn) => wire?.take(conn)))
    this.links.push(link)
    return link
  }

  /** A window: the page's state, on such a link. */
  async window(wire?: Wire): Promise<App> {
    const app = new App(await this.other(wire), noNative)
    await app.enter()
    return app
  }

  /** What Claude was told in `cwd` so far, in order. */
  told(cwd = this.cwd): Told[] {
    const log = join(cwd, "fake-claude.log")
    if (!existsSync(log)) return []
    // The last line may still be on its way.
    const lines = readFileSync(log, "utf8").split("\n").slice(0, -1)
    return lines.flatMap((line) => {
      const said = JSON.parse(line) as { type?: string; response?: { response?: Told } }
      const told = said.type === "control_response" ? said.response?.response : undefined
      return told?.behavior ? [told] : []
    })
  }

  /** Another folder for a chat. */
  folder(name: string): string {
    const folder = join(this.temp, name)
    mkdirSync(folder)
    return folder
  }

  /** In `cwd` (the stage's, or the one given) fake-claude replays `fixture`; it stops after line `pause` until `go`. */
  plays(fixture: string, pause?: number, cwd = this.cwd) {
    copyFileSync(join(FIXTURES, fixture), join(cwd, "fake-claude.jsonl"))
    if (pause !== undefined) writeFileSync(join(this.cwd, "fake-claude.chaos.json"), JSON.stringify({ pause_after_lines: pause }))
  }

  /** In `cwd` fake-claude answers `n` messages, each with "lantern"; it stops in the middle of the first until `go`, if `pause`. */
  answers(n: number, pause = false) {
    const turn = readFileSync(join(FIXTURES, "resume.jsonl"), "utf8").trimEnd()
    writeFileSync(join(this.cwd, "fake-claude.jsonl"), `${Array.from({ length: n }, () => turn).join("\n")}\n`)
    writeFileSync(join(this.cwd, "fake-claude.chaos.json"), JSON.stringify(pause ? { pause_after_lines: 5 } : {}))
  }

  /** The messages Claude got, in order: the text, and before it the bytes of its pictures. */
  got(): string[] {
    const log = join(this.cwd, "fake-claude.log")
    if (!existsSync(log)) return []
    return readFileSync(log, "utf8").split("\n").flatMap((line) => {
      if (!line.startsWith("{")) return []
      const { type, message } = JSON.parse(line) as { type?: string; message?: { content: string | { type: string; text?: string; source?: { media_type: string; data: string } }[] } }
      if (type !== "user" || !message) return []
      if (typeof message.content === "string") return [message.content]
      return [message.content.map((part) => part.text ?? `<${part.source?.media_type} ${part.source?.data}>`).join("")]
    })
  }

  /** The server dies as in a crash, and another takes its place. */
  async kill() {
    // What it was told a moment ago is not on the disk yet.
    await Bun.sleep(KEPT_MS)
    const server = this.servers.at(-1)!
    server.kill("SIGKILL")
    await server.exited
    this.starting = undefined
    await this.start()
  }

  /** Someone starts the server again once it has stopped. */
  async again() {
    expect(await this.servers.at(-1)!.exited).toBe(0)
    this.starting = undefined
    await this.start()
  }

  /** Waits until fake-claude is at its pause. */
  paused = () => until(() => existsSync(join(this.cwd, "fake-claude.reached")), "fake-claude to pause")

  /** fake-claude goes on from its pause. */
  go() {
    writeFileSync(join(this.cwd, "fake-claude.go"), "")
  }

  async close() {
    for (const link of this.links) link.close()
    // A fake-claude still at its pause would wait there for good.
    if (existsSync(this.cwd)) this.go()
    for (const server of this.servers) {
      if (server.exitCode === null && server.signalCode === null) server.kill()
      await server.exited
    }
    rmSync(this.temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
}

/** A test on a stage of its own; skipped without a server. */
function staged(name: string, body: (stage: Stage) => Promise<void>) {
  test.skipIf(!SERVER)(
    name,
    async () => {
      const stage = new Stage()
      try {
        await body(stage)
      } finally {
        await stage.close()
      }
    },
    90_000,
  )
}

staged("it lists the threads, another window's too, and comes back to them after the server died", async (stage) => {
  const app = await stage.window()
  expect(app.serverVersion).toMatch(/^\d+\.\d+\.\d+/)
  expect(app.sessions).toEqual([])
  const open = async (link: ServerLink) => (await link.request({ type: "session.open", cwd: stage.cwd })).session.session_id
  const mine = await open(app.link)
  const theirs = await open(await stage.other())
  await until(() => app.sessions.length === 2, "the other window's thread")
  await app.list()
  const ids = () => app.sessions.map((s) => s.session_id).toSorted()
  expect(ids()).toEqual([mine, theirs].toSorted())
  const { epoch } = app.link
  let dropped = false
  app.watch.on(() => (dropped ||= app.status === "reconnecting"))
  await stage.kill()
  await until(() => dropped && app.status === "connected" && app.listed, "the reconnect")
  expect(app.link.epoch).toBeGreaterThan(epoch)
  await until(() => app.sessions.length === 2, "the threads again")
  expect(ids()).toEqual([mine, theirs].toSorted())
})

staged("after a stop of its own it says so, and finds the next server", async (stage) => {
  const app = await stage.window()
  await app.link.stopServer(false)
  await until(() => app.status === "stopped", "the window to see the stop")
  await stage.again()
  await until(() => app.status === "connected" && app.listed, "the reconnect")
})

/** A thread as a click in the sidebar opens it. */
function target(app: App, id: string): Target {
  const { session_id, chat_id, cwd, title } = app.threads.get(id)!
  return { session_id, chat_id, cwd, title }
}

/** Opens thread `id` in `app`, once its list has it. */
async function show(app: App, id: string) {
  await until(() => app.threads.get(id) !== undefined, "the thread in the list")
  await app.session.open(target(app, id))
  expect(app.session.problem).toBeUndefined()
  expect(app.session.info?.session_id).toBe(id)
}

const items = (app: App): Item[] => app.session.page?.transcript.items ?? []
const said = (app: App, kind: "user" | "assistant" | "notice") => items(app).flatMap((i) => (i.kind === kind ? [i.text] : []))
const busy = (app: App) => app.session.info?.busy === true

/** A transcript without what only a window that watched it live knows: the times, and output while it ran. */
const plainly = (transcript: Transcript) =>
  transcript.items.map((item) => {
    const { watch: _, ...rest } = item
    if (rest.kind === "thinking") return { ...rest, started: undefined, ms: undefined }
    if (rest.kind !== "tool") return rest
    const { id, name, input, view, result, ended } = rest.tool
    return { key: rest.key, id, name, input, view, result, ended }
  })

/** A thread whose fake-claude plays `fixture`, made by another window. */
async function playing(stage: Stage, fixture: string, pause?: number) {
  stage.plays(fixture, pause)
  const other = await stage.other()
  const id = (await other.request({ type: "session.open", cwd: stage.cwd })).session.session_id
  const send = (text: string) => other.request({ type: "session.send", session_id: id, text, send_id: crypto.randomUUID() })
  const approve = (request_id: string) => other.request({ type: "session.approve", session_id: id, request_id, decision: "allow" })
  return { other, id, send, approve }
}

staged("a turn another window sends shows live, the same as a window that comes in the middle or after it", async (stage) => {
  const { id, send, approve } = await playing(stage, "steer.jsonl")
  const live = await stage.window()
  await show(live, id)
  await send("write one.txt")
  await waits(live)
  const card = live.session.cards[0]!
  expect(card).toMatchObject({ kind: "approval", tool: "Bash", input: { command: "echo one > one.txt" } })
  // A window that comes now has the card too.
  const second = await stage.window()
  await show(second, id)
  expect(second.session.cards.map((c) => c.requestId)).toEqual([card.requestId])
  expect(plainly(second.session.page!.transcript)).toEqual(plainly(live.session.page!.transcript))

  await approve(card.requestId)
  await waits(live, 0)
  await waits(second, 0)
  for (const app of [live, second]) await over(app, "pineapple")
  expect(said(live, "user")).toEqual(["write one.txt"])
  const after = await stage.window()
  await show(after, id)
  for (const app of [second, after]) expect(plainly(app.session.page!.transcript)).toEqual(plainly(live.session.page!.transcript))
  expect(live.session.turn.started).toBeUndefined()
})

staged("a subagent's page is the same live and fetched, and its ask is a card of its own", async (stage) => {
  const { id, send, approve } = await playing(stage, "subagents.jsonl")
  const live = await stage.window()
  await show(live, id)
  await send("audit it")
  await waits(live)
  const [agent] = live.session.agents
  expect(agent).toMatchObject({ name: "audit the auth module" })
  expect(live.session.cards[0]).toMatchObject({ kind: "approval", agentId: agent!.id })
  expect(live.session.agentBrief(agent!.id)).toStartWith("Audit src/")
  // The Task's row finds its subagent, and what that asks, by the call's id.
  const task = (app: App) => items(app).flatMap((i) => (i.kind === "tool" && i.tool.id === agent!.id ? [i.tool.name] : []))
  expect(task(live)).toEqual([expect.stringMatching(/^(Task|Agent)$/)])
  // This window came late: the subagent's first events are not in the thread's transcript.
  const late = await stage.window()
  await show(late, id)
  expect(task(late)).toEqual(task(live))
  await waits(late)
  expect(late.session.agents.map((a) => a.id)).toEqual([agent!.id])
  expect(late.session.cards[0]?.agentId).toBe(agent!.id)
  late.session.view(agent!.id)
  live.session.view(agent!.id)
  const own = (app: App) => app.session.agentPage(agent!.id)?.transcript
  await until(() => (own(late)?.items.length ?? 0) > 0, "the subagent's transcript")
  expect(late.session.viewing).toBe(agent!.id)

  await approve(live.session.cards[0]!.requestId)
  // The list that says `busy` may come after the turn's events.
  await until(() => [live, late].every((app) => !busy(app) && said(app, "assistant").includes("Done.")), "the end of the turn")
  expect(live.session.agents[0]).toMatchObject({ state: "done" })
  expect(own(live)!.items.findLast((i) => i.kind === "assistant")).toMatchObject({ text: "The auth module is fine." })
  expect(plainly(own(late)!)).toEqual(plainly(own(live)!))
  // The subagent's words are not the thread's.
  expect(said(live, "assistant")).toEqual(["I'll hand the audit to an agent.", "Done."])
})

staged("a Task whose subagent works in the background says how that goes, live and in a window that comes late", async (stage) => {
  const { id, send, approve } = await playing(stage, "subagents_background.jsonl")
  const live = await stage.window()
  await show(live, id)
  await send("audit it")
  const call = (app: App) => {
    const agent = app.session.agents[0]!
    const tool = app.session.page!.transcript.tool(agent.id)!
    const asked = pendingCalls(app.session.cards, app.session.page!.transcript)
    return { launched: launched(tool), state: callState(tool, agent, asked.get(tool.id)), end: agentOutcome(agent).right[0]!.text }
  }
  // The call was answered at once, only to say that the subagent started, and the turn is over.
  // The list that says `busy` may come after the turn's events.
  await until(() => !busy(live) && said(live, "assistant").includes("The audit runs in the background."), "the end of the turn")
  expect(call(live)).toMatchObject({ launched: true, state: "running" })
  // fake-claude plays on only after another message.
  await send("and now?")
  await waits(live)
  expect(call(live)).toMatchObject({ launched: true, state: "waiting" })
  const late = await stage.window()
  await show(late, id)
  expect(call(late)).toMatchObject({ launched: true, state: "waiting" })
  await approve(live.session.cards[0]!.requestId)
  await until(() => [live, late].every((app) => app.session.agents[0]?.state === "done"), "the subagent to end")
  for (const app of [live, late]) {
    expect(call(app).state).toBe("done")
    expect(call(app).end).not.toContain("launched")
  }
})

for (const lines of [3, 4, 5]) {
  staged(`a background subagent whose claude exits after line ${lines} has failed, and its Task says so`, async (stage) => {
    const { id, send } = await playing(stage, "subagents_background.jsonl")
    writeFileSync(join(stage.cwd, "fake-claude.chaos.json"), JSON.stringify({ exit_after_lines: lines }))
    const app = await stage.window()
    await show(app, id)
    await send("audit it")
    await until(() => app.session.agents[0]?.state === "failed", "the subagent to end")
    const agent = app.session.agents[0]!
    expect(callState(app.session.page!.transcript.tool(agent.id)!, agent, undefined)).toBe("failed")
  })
}

staged("a question is a card, and goes once it is answered elsewhere", async (stage) => {
  const { other, id, send } = await playing(stage, "ask_user_question.jsonl")
  const app = await stage.window()
  await show(app, id)
  await send("a project, please")
  await waits(app)
  const card = app.session.cards[0]!
  if (card.kind !== "question") throw new Error("not a question")
  expect(card.questions[0]!.question).toBe("What should the project be?")
  const answers = { [card.questions[0]!.question]: card.questions[0]!.options[0]!.label }
  await other.request({ type: "session.answer", session_id: id, request_id: card.requestId, answers })
  await until(() => app.session.cards.length === 0, "the card to go")
})

staged("a chat that said nothing yet shows the plan's limits another one on its login heard", async (stage) => {
  const { id, send } = await playing(stage, "text.jsonl")
  const app = await stage.window()
  await show(app, id)
  await send("say it")
  await until(() => app.link.facts.of(id).limits !== undefined, "the limits")
  const second = (await (await stage.other()).request({ type: "session.open", cwd: stage.cwd })).session.session_id
  await show(app, second)
  await until(() => app.link.facts.of(second).limits !== undefined, "the same limits")
  expect(app.link.facts.of(second).limits).toEqual(app.link.facts.of(id).limits)
  expect(app.facts.limits).toEqual(app.link.facts.of(id).limits)
})

staged("switching threads and back misses nothing", async (stage) => {
  const { id, send } = await playing(stage, "text.jsonl")
  const second = (await (await stage.other()).request({ type: "session.open", cwd: stage.cwd })).session.session_id
  const app = await stage.window()
  await show(app, id)
  await show(app, second)
  // Nobody of this window is on the first while its turn runs.
  await send("while you are away")
  await until(() => stage.got().length === 1 && app.threads.get(id)?.busy === false, "the turn, in the list")
  expect(items(app)).toEqual([])
  // Two opens at once: the last one asked for shows, whole.
  void app.session.open(target(app, second))
  await show(app, id)
  expect(said(app, "user")).toEqual(["while you are away"])
  await until(() => said(app, "assistant").length === 1 && !busy(app), "the reply")
})

staged("the model and the effort are chosen from the catalog, and every window and a later one has them", async (stage) => {
  const { id } = await playing(stage, "text.jsonl")
  const app = await stage.window()
  const other = await stage.window()
  await show(app, id)
  await show(other, id)
  await until(() => app.link.catalog.models().length > 0, "the models")
  pickModel(app)
  const { rows, title } = app.models.list!
  expect(title).toBe("model")
  // Only the window that asked has it.
  expect(other.models.list).toBeUndefined()
  const row = rows.find((one) => app.link.catalog.models().some((model) => one.id === `${model.provider}/${model.id}` && effortRows(model).length > 1))!
  const model = row.id.split("/")[1]!
  await app.models.choose(row.id)
  await until(() => app.models.list?.title === "effort", "the efforts")
  await until(() => [app, other].every((one) => one.session.info?.model === model), "the model, in both windows")
  const effort = app.models.list!.rows.at(-1)!.id
  await app.models.choose(effort)
  await until(() => app.models.list === undefined && [app, other].every((one) => one.session.info?.effort === effort), "the effort, in both windows")
  const late = await stage.window()
  await show(late, id)
  await until(() => late.session.info?.model === model && late.session.info.effort === effort, "both, in a late window")
  // The list opens on what is set.
  pickModel(late)
  expect(late.models.list?.current).toBe(row.id)
})

staged("the tasks and what a subagent did are the same live and in a window that comes late", async (stage) => {
  const { id, send, approve } = await playing(stage, "subagents.jsonl")
  const live = await stage.window()
  await show(live, id)
  const tasks = (app: App) => {
    const { rows, done, all } = taskList(app.session.todos, app.session.agents)
    return { done, all, rows: rows.map((row) => (row.kind === "agent" ? `${row.mark} ${row.agent.name}` : row.kind === "todo" ? `${row.status} ${row.text}` : row.kind)) }
  }
  expect(tasks(live)).toEqual({ done: 0, all: 0, rows: [] })
  await send("audit it")
  await waits(live)
  const waiting = { done: 0, all: 2, rows: ["in_progress Auditing the auth module", "pending write the release notes", "others", "needs audit the auth module"] }
  expect(tasks(live)).toEqual(waiting)
  const late = await stage.window()
  await show(late, id)
  expect(tasks(late)).toEqual(waiting)

  await approve(live.session.cards[0]!.requestId)
  await until(() => [live, late].every((app) => !busy(app) && app.session.agents[0]?.state === "done"), "the end of the turn")
  const after = await stage.window()
  await show(after, id)
  for (const app of [live, late, after]) {
    const [agent] = app.session.agents
    // Its own todos and the calls it made, not the main chat's.
    expect(agent).toMatchObject({ n: 1, state: "done", tools: 2 })
    expect(agent!.result).toMatch(/^The auth module is fine[^\n]*$/)
    expect(agent).toEqual(live.session.agents[0]!)
    expect(tasks(app)).toEqual({ ...waiting, rows: waiting.rows.with(3, "done audit the auth module") })
    app.session.view(agent!.id)
  }
  const own = (app: App) => app.session.agentPage(live.session.agents[0]!.id)?.transcript
  await until(() => [live, late, after].every((app) => (own(app)?.items.length ?? 0) > 0), "the subagent's page")
  expect(plainly(own(after)!)).toEqual(plainly(own(live)!))
  expect(plainly(own(late)!)).toEqual(plainly(own(live)!))
})

// Writing. What the user does goes through the composer, as in the page.

/** The user writes `text` and presses Enter. */
async function enter(app: App, text: string) {
  app.composer.type(text)
  await app.composer.enter()
}

/** A window on the home screen, the stage's folder chosen. */
async function home(stage: Stage, wire?: Wire): Promise<App> {
  const app = await stage.window(wire)
  app.folders.choose(stage.cwd)
  return app
}

/** The queue as the window shows it. */
const queue = (app: App) => app.sends.queue().map((item) => `${item.text}${item.waits ? " (waits)" : ""}`)
const count = (all: readonly string[], text: string) => all.filter((one) => one === text).length
/** Nothing runs, waits or is on its way. */
const settled = (app: App) => !busy(app) && app.sends.shown().length === 0 && app.sends.queue().every((item) => item.waits)
/** Every row of a message sent is in the transcript or under it, never both and never neither. */
function watched(app: App, text: string): string[] {
  const faults: string[] = []
  const look = () => {
    const rows = count(said(app, "user"), text)
    const own = app.sends.shown().filter((one) => one.message.text === text).length
    if (rows + own > 1) faults.push(`${rows} in the transcript, ${own} on the way`)
  }
  app.sends.watch.on(look)
  app.session.watch.on(look)
  return faults
}

staged("a first message on the home screen starts a thread, shows at once, and its reply comes whole", async (stage) => {
  stage.answers(2, true)
  const app = await home(stage)
  const faults = watched(app, "hello there")
  await enter(app, "hello there")
  expect(app.session.info).toBeDefined()
  expect(app.composer.draft.text).toBe("")
  // Sent: it shows, by the window's own row until the server's comes.
  expect([...said(app, "user"), ...app.sends.shown().map((one) => one.message.text)]).toEqual(["hello there"])
  await stage.paused()
  stage.go()
  await until(() => settled(app) && said(app, "assistant").length === 1, "the end of the turn")
  expect(items(app).findLast((i) => i.kind === "assistant")).toMatchObject({ text: "lantern", done: true })
  await enter(app, "and again")
  await until(() => settled(app) && said(app, "assistant").length === 2, "the second turn")
  expect(said(app, "user")).toEqual(["hello there", "and again"])
  expect(stage.got()).toEqual(["hello there", "and again"])
  expect(faults).toEqual([])
  // The server tells of a thread a moment later, several changes in one.
  await until(() => app.sessions.length > 0, "the thread in the list")
  expect(app.sessions).toHaveLength(1)
})

staged("a folder that is gone starts no thread, and keeps the words", async (stage) => {
  const app = await home(stage)
  const kept = app.folders.current()
  rmSync(stage.cwd, { recursive: true })
  await enter(app, "hello")
  await until(() => app.session.problem !== undefined || app.composer.said !== undefined, "why it did not go")
  expect(app.composer.draft.text).toBe("hello")
  expect(app.folders.current()).toBe(kept)
})

staged("messages written while Claude works wait, are edited, moved, taken out and sent now, and go in the order shown", async (stage) => {
  stage.answers(6, true)
  const app = await home(stage)
  await enter(app, "run")
  await stage.paused()
  for (const text of ["one", "two", "three", "four"]) await enter(app, text)
  await until(() => queue(app).length === 4 && app.sends.shown().length === 0, "the queue")
  expect(queue(app)).toEqual(["one", "two", "three", "four"])
  const item = (text: string) => app.sends.queue().find((q) => q.text === text)!

  await app.composer.edit(item("two"))
  expect(app.composer.draft.text).toBe("two")
  await enter(app, "two, changed")
  expect(app.composer.draft.text).toBe("")
  expect(await app.sends.withdraw(item("one"))).toBe("done")
  await until(() => queue(app).length === 3, "one to go")
  expect(await app.sends.move(item("four"), 0)).toBe("done")
  await until(() => queue(app)[0] === "four", "the move")
  expect(await app.sends.sendNow(item("three"))).toBe("done")
  await until(() => queue(app)[0] === "three", "the one sent now")
  expect(queue(app)).toEqual(["three", "four", "two, changed"])
  expect(said(app, "user")).toEqual(["run"])

  stage.go()
  await until(() => settled(app) && said(app, "assistant").length === 4, "every turn")
  expect(said(app, "user")).toEqual(["run", "three", "four", "two, changed"])
  expect(stage.got()).toEqual(["run", "three", "four", "two, changed"])
})

staged("a queued message another window changed first is not written over unseen, and one that went leaves the text", async (stage) => {
  stage.answers(3, true)
  const [app, other] = [await home(stage), await stage.other()]
  await enter(app, "run")
  await stage.paused()
  const long = `a long one ${"\u00e9".repeat(5000)}`
  await enter(app, long)
  await until(() => queue(app).length === 1, "the queue")
  const { session_id } = app.session.info!
  await other.request({ type: "session.open", session_id, cwd: stage.cwd })
  await app.composer.edit(app.sends.queue()[0]!)
  expect(app.composer.draft.text).toBe(long)
  await other.request({ type: "session.queue", session_id, item: "q1", rev: 1, op: { kind: "edit", text: "theirs" } })
  await until(() => queue(app)[0] === "theirs", "their change")
  await enter(app, "mine")
  // The first Enter is refused or says so; the second is on purpose.
  expect(app.composer.draft.text).toBe("mine")
  expect(queue(app)).toEqual(["theirs"])
  expect(app.composer.said).toMatchObject({ level: "warn" })
  await app.composer.enter()
  await until(() => queue(app)[0] === "mine", "the change saved over theirs")

  await app.composer.edit(app.sends.queue()[0]!)
  app.composer.type("mine, better")
  stage.go()
  await until(() => said(app, "user").includes("mine"), "the message to go")
  await until(() => settled(app), "the end")
  expect(app.composer.draft.text).toBe("mine, better")
  // An ordinary draft now.
  await app.composer.enter()
  await until(() => settled(app) && said(app, "user").includes("mine, better"), "its own turn")
  expect(stage.got()).toEqual(["run", "mine", "mine, better"])
})

staged("a steered message goes into the turn that runs, ahead of the queue, and answers no card", async (stage) => {
  const { app } = await asked(stage, "steer.jsonl")
  await enter(app, "later")
  await until(() => queue(app).length === 1, "the queue")
  app.composer.type("also the docs")
  await app.composer.enter(true)
  expect(app.composer.draft.text).toBe("")
  await until(() => said(app, "user").includes("also the docs") && app.sends.shown().length === 0, "it in the turn")
  expect(queue(app)).toEqual(["later"])
  expect([app.session.cards.length, stage.told()]).toEqual([1, []])
  expect(stage.got()).toEqual(["go on", "also the docs"])
})

staged("a message steered with no turn running starts one, once", async (stage) => {
  stage.answers(2)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
  app.composer.type("too late to steer")
  await app.composer.enter(true)
  await until(() => settled(app) && said(app, "assistant").length === 2, "its turn")
  expect(said(app, "user")).toEqual(["first", "too late to steer"])
  expect(stage.got()).toEqual(["first", "too late to steer"])
})

staged("Stop ends the turn and makes the queue wait; the next message goes on with it", async (stage) => {
  stage.answers(4, true)
  const app = await home(stage)
  await enter(app, "run")
  await stage.paused()
  for (const text of ["one", "two"]) await enter(app, text)
  await until(() => queue(app).length === 2, "the queue")
  app.sends.stop()
  await until(() => queue(app).every((q) => q.endsWith("(waits)")), "the queue to wait")
  stage.go()
  await until(() => !busy(app), "the turn to end")
  expect(queue(app)).toEqual(["one (waits)", "two (waits)"])
  expect(said(app, "user")).toEqual(["run"])
  await enter(app, "ahead")
  await until(() => settled(app) && said(app, "assistant").length === 4, "every turn")
  // What waited goes first, as the queue shows it.
  expect(stage.got()).toEqual(["run", "one", "two", "ahead"])
})

staged("pictures go with their message in the order of their marks, sent at once and from the queue", async (stage) => {
  stage.answers(2, true)
  const app = await home(stage)
  const [a, b] = ["iVBORw0KGgoAAAAN", "iVBORw0KGgoBBBBB"].map((data) => ({ media_type: "image/png", data }))
  const first = pictured({ text: "", chips: [] }, a!)
  const second = pictured({ text: first.mark, chips: [first] }, b!)
  // The second one's mark comes first.
  const text = `${second.mark} before ${first.mark}`
  const got = `<image/png ${b!.data}><image/png ${a!.data}>${text}`
  app.composer.put({ text, chips: [first, second] })
  await app.composer.enter()
  await stage.paused()
  await until(() => said(app, "user").length === 1, "the message")
  const row = items(app).find((i) => i.kind === "user")!
  expect(app.sends.picturesOf(row).map((p) => p.data)).toEqual([b!.data, a!.data])
  app.composer.put({ text, chips: [first, second] })
  await app.composer.enter()
  await until(() => queue(app).length === 1, "the queue")
  expect(app.sends.queue()[0]).toMatchObject({ images: 2 })
  stage.go()
  await until(() => settled(app) && said(app, "assistant").length === 2, "both turns")
  expect(stage.got()).toEqual([got, got])
})

staged("two windows that send at the same moment: each message goes once, and both show the same", async (stage) => {
  stage.answers(8)
  const one = await home(stage)
  await enter(one, "first")
  await until(() => settled(one) && said(one, "assistant").length === 1, "the first turn")
  const two = await stage.window()
  await show(two, one.session.info!.session_id)
  const texts = ["a1", "a2", "a3", "b1", "b2", "b3"]
  await Promise.all([one, two].map(async (app, i) => {
    for (const text of texts.slice(i * 3, i * 3 + 3)) await enter(app, text)
  }))
  await until(() => [one, two].every((app) => settled(app) && queue(app).length === 0 && said(app, "assistant").length === 7), "every turn")
  expect(said(one, "user").toSorted()).toEqual(["first", ...texts].toSorted())
  // Each window's own in the order it wrote them.
  for (const own of ["a", "b"]) expect(said(one, "user").filter((t) => t.startsWith(own))).toEqual([1, 2, 3].map((n) => `${own}${n}`))
  expect(stage.got()).toEqual(said(one, "user"))
  expect(plainly(two.session.page!.transcript)).toEqual(plainly(one.session.page!.transcript))
  expect([one.composer.draft.text, two.composer.draft.text]).toEqual(["", ""])
})

for (const fate of ["lost", "unanswered"] as const) {
  staged(`a connection that drops with a message ${fate}: it goes once, by itself`, async (stage) => {
    stage.answers(4)
    const wire = new Wire()
    const app = await home(stage, wire)
    await enter(app, "first")
    await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
    // The drop is over in a moment. Nobody can say yet what became of the message: it is somewhere the user sees.
    const seen: boolean[] = []
    app.watch.on(() => app.status === "reconnecting" && setTimeout(() => seen.push(app.composer.draft.text === "in flight" || app.sends.shown().length === 1 || said(app, "user").includes("in flight"))))
    wire.next = { method: "send", fate }
    await enter(app, "in flight")
    await until(() => seen.length > 0, "the drop")
    expect(seen).not.toContain(false)
    await until(() => app.status === "connected" && app.listed && !app.session.opening, "the reconnect")
    await until(() => said(app, "user").includes("in flight") && settled(app), "its turn")
    expect(app.composer.draft.text).toBe("")
    expect(count(said(app, "user"), "in flight")).toBe(1)
    expect(stage.got()).toEqual(["first", "in flight"])
  })
}

for (const when of ["with a message in flight", "once Claude has the message"]) {
  staged(`a server killed ${when}: the words are in the chat or in the box, and Claude never gets them twice unasked`, async (stage) => {
    stage.answers(4)
    const app = await home(stage)
    await enter(app, "first")
    await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
    app.composer.type("in flight")
    const sending = app.composer.enter()
    if (when === "once Claude has the message") await until(() => stage.got().includes("in flight"), "Claude to have it")
    void stage.kill()
    await sending
    await until(() => app.status === "reconnecting", "the drop")
    await until(() => app.status === "connected" && app.listed && !app.session.opening && !busy(app), "the reconnect")
    expect(stage.servers).toHaveLength(2)
    const inBox = () => app.composer.draft.text === "in flight"
    await until(() => inBox() || said(app, "user").includes("in flight"), "the words")
    expect(count(stage.got(), "in flight")).toBeLessThanOrEqual(1)
    if (!inBox()) return
    // As often as it takes, but by the user's own Enter: the server says what became of it.
    const before = count(stage.got(), "in flight")
    await app.composer.enter()
    await until(() => app.sends.shown().length === 0 && !busy(app), "the server's word")
    expect(count(stage.got(), "in flight")).toBeLessThanOrEqual(before + 1)
    if (count(stage.got(), "in flight") === before) expect(app.composer.said).toBeDefined()
  })
}

staged("a server killed with messages in the queue: they are in the thread that comes back, and go once each", async (stage) => {
  stage.answers(1, true)
  const app = await home(stage)
  await enter(app, "run")
  await stage.paused()
  for (const text of ["one", "two"]) await enter(app, text)
  await until(() => queue(app).length === 2 && app.sends.shown().length === 0, "the queue")
  app.composer.type("not sent yet")
  void stage.kill()
  await until(() => app.status === "reconnecting", "the drop")
  stage.go()
  stage.answers(4)
  await until(() => app.status === "connected" && app.listed && !app.session.opening && queue(app).length === 2, "the reconnect")
  expect(app.composer.draft.text).toBe("not sent yet")
  expect(queue(app)).toEqual(["one", "two"])
  // The server goes on with the thread only once something is asked of it.
  expect(await app.sends.sendNow(app.sends.queue()[0]!)).toBe("done")
  await until(() => queue(app).length === 0 && settled(app) && said(app, "user").includes("two"), "both turns")
  for (const text of ["one", "two"]) expect(count(stage.got(), text)).toBe(1)
})

staged("a thread another window closes says so, and keeps what is in the box", async (stage) => {
  stage.answers(1)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
  app.composer.type("half a thought")
  const other = await stage.other()
  await other.request({ type: "session.close", session_id: app.session.info!.session_id })
  await until(() => notices(app).includes("closed"), "the word of it")
  expect(app.composer.draft.text).toBe("half a thought")
})

staged("H7's commands run in the thread, those of the terminal stay in the box, and Claude's go to Claude", async (stage) => {
  stage.answers(3)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
  await enter(app, "/rename A better name")
  await until(() => app.session.info?.title === "A better name", "the name")
  expect(app.composer.draft.text).toBe("")
  await enter(app, "/plugin install x")
  await until(() => app.composer.draft.text === "/plugin install x", "the words back")
  expect(app.composer.said?.text).toContain("terminal window")
  await enter(app, "/compact now")
  await until(() => settled(app) && said(app, "assistant").length === 2, "Claude's command")
  expect(stage.got()).toEqual(["first", "/compact now"])
  const { session_id, cwd } = app.session.info!
  await enter(app, "/clear")
  // The home screen, in the same folder: the first message makes the thread, not the command.
  await until(() => app.session.info === undefined, "the home screen")
  expect(app.folders.current()).toBe(cwd)
  await enter(app, "a new start")
  await until(() => said(app, "user").includes("a new start"), "the first message of the new thread")
  expect(app.session.info).toMatchObject({ cwd })
  expect(app.session.info!.session_id).not.toBe(session_id)
})

staged("a plugin's command runs in its plugin, and what H7's own say shows; neither goes to Claude", async (stage) => {
  stage.answers(2)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
  await enter(app, "/version")
  await until(() => said(app, "notice").some((text) => text.includes("This window: desktop")), "H7's version")
  // The bundled plugins start with the server; its catalog says when one is there.
  const { session_id, cwd } = app.session.info!
  const listed = () => (void app.commands.load({ session_id, cwd }), app.commands.of({ session_id, cwd })?.some((c) => c.name === "usage" && c.source === "plugin") === true)
  await until(listed, "/usage in the list")
  await enter(app, "/usage")
  await until(() => app.sends.all.length === 0, "the command run")
  expect(app.composer.said).toBeUndefined()
  expect(app.composer.draft.text).toBe("")
  // The plugin asks this window to open its panel.
  const page = () => app.pluginUi.mount(app.pluginUi.page ?? "")
  await until(() => page()?.pluginName === "usage", "the panel of /usage")
  app.pluginUi.back()
  expect(app.pluginUi.page).toBeUndefined()
  await enter(app, "/usage")
  await until(() => page()?.pluginName === "usage", "the panel again")
  expect(stage.got()).toEqual(["first"])
})

staged("a chat moves to another account and back, only when it is chosen and agreed to", async (stage) => {
  const work = "claude.k7fm2q9x"
  const folder = stage.work(work)
  stage.answers(6)
  const app = await home(stage)
  const turn = async (text: string, replies: number) => {
    await enter(app, text)
    await until(() => settled(app) && said(app, "assistant").length === replies, `the reply to ${text}`)
  }
  // On the home screen it starts the thread, and nothing is said in it.
  await enter(app, "/account")
  await until(() => app.models.list?.title === "account", "the list of a new thread")
  expect(app.tells.now).toBeUndefined()
  app.models.close()
  const begun = app.session.info!.session_id
  await turn("the first", 1)
  const thread = app.session.info!.session_id
  expect(thread).toBe(begun)
  const asked: string[][] = []
  const { link } = app
  const use = link.useAccount.bind(link)
  link.useAccount = async (id, to, accepted) => {
    asked.push([to, ...accepted])
    // The reply shows a moment before the server's turn is over: until then it moves nothing.
    for (;;) {
      try {
        return await use(id, to, accepted)
      } catch (error) {
        if (!(error as Error).message.includes("A turn is running")) throw error
        await Bun.sleep(50)
      }
    }
  }
  await enter(app, "/account")
  await until(() => app.models.list?.title === "account", "the list")
  expect(app.models.list!.rows.map(({ id, label }) => [id, label])).toEqual([["claude", "Main"], [work, "Work"]])
  expect(link.loginOf(thread)).toBe("claude")
  await app.models.choose(work)
  expect(app.tells.now).toBeUndefined()
  await until(() => link.loginOf(thread) === work, "the move")
  // Main's words go to Work only with a call that says so.
  expect(asked).toEqual([[work], [work, "claude"]])
  await until(() => app.threads.get(thread)?.backend?.name.endsWith("(Work)") === true, "the account's name")
  expect(existsSync(join(folder, "projects"))).toBe(false)
  await turn("the second", 2)
  expect(existsSync(join(folder, "projects"))).toBe(true)
  await enter(app, "/account MAIN")
  await until(() => link.loginOf(thread) === "claude", "the move back")
  await turn("the third", 3)
  expect(stage.got().filter((text) => text.includes("the third"))).toHaveLength(1)
  // The chat says each move where it was made, and who wrote each answer.
  const { items } = app.session.page!.transcript
  expect(items.flatMap((item) => (item.kind === "route" && item.tone === "route" ? [item.text] : []))).toEqual(["Now on Claude Code (Work)", "Now on Claude Code"])
  expect(items.flatMap((item) => (item.kind === "assistant" ? [item.by] : []))).toEqual(["Claude Code", "Claude Code (Work)", "Claude Code"])
})

staged("a plugin's key runs in its plugin, and its answer shows in the chat", async (stage) => {
  // The server's own fixture: ctrl+g answers "jumped".
  cpSync(join(import.meta.dir, "..", "..", "..", "server", "h7-server", "tests", "fixtures", "plugin_test", "intents"), join(stage.home, "plugins", "intents"), { recursive: true })
  stage.answers(1)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
  const keys = new PluginKeys(app.pluginUi, app.tells, OWN_KEYS)
  await until(() => keys.rows().some((row) => row.plugin === "intents"), "its key in the list")
  // Every other key the bundled plugins ask for is the app's own.
  expect(keys.rows()).toEqual([{ keys: ["ctrl+g"], what: "Jump", plugin: "intents" }])
  expect(keys.press("ctrl+g", true)).toBe(true)
  await until(() => said(app, "notice").includes("jumped"), "what it answered")
  expect(app.tells.now).toBeUndefined()
  expect(stage.got()).toEqual(["first"])
})

staged("the smoke run writes one message in the folder made for it, and none without", async (stage) => {
  const run = async () => {
    const app = await stage.window()
    const text = (selector: string) => ({ [WRITTEN]: said(app, "user")[0], [ANSWER]: said(app, "assistant")[0] })[selector]
    const results: [boolean, string][] = []
    await smoke({ app: () => app, failed: () => undefined, text, done: async (ok, detail) => results.push([ok, detail]), timeoutMs: 10_000 })
    return results
  }
  const [[ok, why]] = (await run()) as [[boolean, string]]
  expect([ok, why]).toEqual([false, expect.stringContaining("nothing was sent")])
  const folder = smokeChat(stage.claude)
  expect(await run()).toEqual([[true, expect.stringMatching(/reply "lantern"$/)]])
  const got = readFileSync(join(folder, "fake-claude.log"), "utf8").split("\n").filter((line) => line.includes(SMOKE_MESSAGE))
  expect(got).toHaveLength(1)
})

/** The first card of `app`, an approval. */
function approval(app: App): Approval {
  const card = app.session.cards[0]
  if (card?.kind !== "approval") throw new Error("no approval in front")
  return card
}

/** The first card of `app`, questions. */
function asking(app: App): Asking {
  const card = app.session.cards[0]
  if (card?.kind !== "question") throw new Error("no question in front")
  return card
}

/** Chooses the front approval's yes or no, as a press on its row. */
function choose(app: App, answer: "yes" | "no") {
  const card = approval(app)
  const option = approvalOptions(card).find((o) => o.answer === answer)
  if (!option) throw new Error(`no ${answer} offered`)
  app.asks.choose(card, option)
  return card
}

/** Waits for `cards` cards that can be answered. */
async function waits(app: App, cards = 1) {
  await until(() => app.session.cards.length === cards, `${cards} cards`)
  // A card comes with the log, a moment before the server takes an answer to it.
  if (cards > 0) await Bun.sleep(300)
}
const over = (app: App, last: string) => until(() => !busy(app) && said(app, "assistant").some((text) => text.includes(last)), "the end of the turn")
const notices = (app: App) => items(app).flatMap((i) => (i.kind === "notice" ? [i.text] : []))

/** A window on a new thread that plays `fixture`, once a message went to it. */
async function asked(stage: Stage, fixture: string) {
  const thread = await playing(stage, fixture)
  const app = await stage.window(stage.wire)
  await show(app, thread.id)
  await thread.send("go on")
  await until(() => app.session.cards.length > 0, "the card")
  await waits(app, app.session.cards.length)
  return { ...thread, app }
}

staged("yes in the window runs the call as it was asked for", async (stage) => {
  const { app } = await asked(stage, "approval_allow.jsonl")
  const { input } = choose(app, "yes")
  expect(app.asks.of(app.session.cards[0]!).stage).toBe("sending")
  await over(app, "I created")
  expect(app.session.cards).toEqual([])
  expect(stage.told()).toMatchObject([{ behavior: "allow", updatedInput: input as Record<string, unknown> }])
  expect(notices(app)).toEqual([])
})

staged("don't ask again in this folder is kept by the server, and the call runs", async (stage) => {
  const { app } = await asked(stage, "approval_allow.jsonl")
  const card = app.session.cards[0] as Approval
  const options = () => approvalOptions(app.asks.offered(card))
  await until(() => options().some((o) => o.scope === "folder"), "the offer")
  await until(() => app.asks.guardLeft() === 0, "the card to take answers")
  app.asks.choose(card, options().find((o) => o.scope === "folder")!)
  await over(app, "I created")
  expect(app.session.cards).toEqual([])
  expect(stage.told()).toMatchObject([{ behavior: "allow" }])
  expect(notices(app)).toEqual([])
  // One rule, for this folder and for no other.
  const { folders, global } = JSON.parse(readFileSync(join(stage.home, "threads", "rules.json"), "utf8")) as { folders: Record<string, unknown[]>; global: unknown[] }
  expect(Object.values(folders).map((rules) => rules.length)).toEqual([1])
  expect(Object.keys(folders)[0]!.replaceAll("\\", "/")).toEndWith("/chat")
  expect(global).toEqual([])
})

staged("what a kept rule allows comes up in no window, not for a moment", async (stage) => {
  const first = await asked(stage, "approval_allow.jsonl")
  const card = approval(first.app)
  const options = () => approvalOptions(first.app.asks.offered(card))
  await until(() => options().some((o) => o.scope === "folder"), "the offer")
  await until(() => first.app.asks.guardLeft() === 0, "the card to take answers")
  first.app.asks.choose(card, options().find((o) => o.scope === "folder")!)
  await over(first.app, "I created")
  // The same call again, in another thread of the folder.
  const { id, send } = await playing(stage, "approval_allow.jsonl")
  const app = await stage.window()
  await show(app, id)
  let cards = 0
  app.session.watch.on(() => (cards = Math.max(cards, app.session.cards.length)))
  await send("go on")
  await over(app, "I created")
  expect(cards).toBe(0)
  expect(stage.told().at(-1)).toMatchObject({ behavior: "allow" })
})

staged("no tells Claude the reason, or to stop when there is none", async (stage) => {
  const { app } = await asked(stage, "approval_parallel.jsonl")
  await waits(app, 2)
  const first = choose(app, "no")
  // It opens the box for the reason, and says nothing yet.
  expect(app.asks.of(first).shows).toBe("reason")
  app.asks.change(first, { reason: "  use cargo nextest\n" })
  app.asks.deny(first)
  await waits(app, 1)
  app.asks.deny(choose(app, "no"))
  await over(app, "Both ran.")
  const [one, two] = stage.told()
  expect(one).toMatchObject({ behavior: "deny", message: expect.stringContaining("use cargo nextest") })
  expect(two).toMatchObject({ behavior: "deny", message: expect.stringContaining("Stop here") })
})

staged("several asks are answered one after another, each its own way", async (stage) => {
  const { app } = await asked(stage, "approval_parallel.jsonl")
  await waits(app, 2)
  const commands = () => app.session.cards.map((c) => (c.kind === "approval" ? (c.input as { command: string }).command : ""))
  expect(commands()).toEqual(["cargo test a", "cargo test b"])
  choose(app, "yes")
  await waits(app, 1)
  expect(commands()).toEqual(["cargo test b"])
  app.asks.deny(choose(app, "no"))
  await over(app, "Both ran.")
  expect(stage.told().map((t) => t.behavior)).toEqual(["allow", "deny"])
})

staged("a command edited before the yes runs as it was edited, the rest of the input as it was", async (stage) => {
  const { app } = await asked(stage, "steer.jsonl")
  const card = approval(app)
  const { description } = card.input as { description: string }
  app.asks.change(card, { shows: "edit", edits: new Map([["command", "echo two > two.txt\necho three"]]) })
  app.asks.allowEdited(card)
  expect(app.asks.of(card).stage).toBe("dialog")
  await over(app, "pineapple")
  expect(stage.told()).toEqual([expect.objectContaining({ behavior: "allow", updatedInput: { command: "echo two > two.txt\necho three", description } })])
})

staged("questions are answered one at a time, with ticks and the user's own words", async (stage) => {
  const { app } = await asked(stage, "ask_user_question.jsonl")
  const card = asking(app)
  const [project, tools] = card.questions
  const q = app.asks.of(card).questions!
  // The one after the options is Other.
  app.asks.step(card, (q) => q.moveBy(q.choices()))
  app.asks.step(card, (q) => q.choose())
  app.asks.step(card, (q) => void (q.typing = "A CSV parser, small"))
  app.asks.step(card, (q) => q.type("enter"))
  expect(q.current()).toBe(tools)
  for (const at of [1, 0]) {
    app.asks.step(card, (q) => void (q.cursor = at))
    app.asks.step(card, (q) => q.toggle())
  }
  app.asks.step(card, (q) => q.choose())
  expect(q.reviewing()).toBe(true)
  expect(stage.told()).toEqual([])
  app.asks.step(card, (q) => q.choose())
  await waits(app, 0)
  await until(() => stage.told().length === 1, "Claude to hear the answers")
  expect(stage.told()[0]!.updatedInput!.answers).toEqual({ [project!.question]: "A CSV parser, small", [tools!.question]: "plain JS, TypeScript" })
})

staged("questions cannot be dismissed, and are still there to be answered", async (stage) => {
  const { app } = await asked(stage, "ask_user_question.jsonl")
  app.asks.step(asking(app), () => "cancel")
  expect(app.asks.of(asking(app))).toMatchObject({ stage: "open", said: { text: expect.stringContaining("cannot dismiss") } })
  expect(stage.told()).toEqual([])
})

staged("a subagent's ask is answered from the main thread, and the subagent goes on", async (stage) => {
  const { app } = await asked(stage, "subagents.jsonl")
  const late = await stage.window()
  await show(late, app.session.info!.session_id)
  await waits(late)
  expect(approval(late).agentId).toBe(app.session.agents[0]!.id)
  choose(late, "yes")
  await over(app, "Done.")
  await over(late, "Done.")
  for (const window of [app, late]) {
    expect(window.session.cards).toEqual([])
    expect(window.session.agents[0]).toMatchObject({ state: "done" })
  }
  expect(stage.told()).toMatchObject([{ behavior: "allow", updatedInput: { command: "cargo test auth" } }])
})

staged("a subagent that asks after the turn ended is answered too", async (stage) => {
  const { id, send } = await playing(stage, "subagents_background.jsonl")
  const app = await stage.window()
  await show(app, id)
  await send("audit it")
  await over(app, "The audit runs in the background.")
  await send("and now?")
  await waits(app)
  choose(app, "yes")
  await until(() => app.session.agents[0]?.state === "done", "the subagent to end")
  expect(app.session.cards).toEqual([])
})

staged("two windows answer at once: Claude hears one of them, and the other window says so", async (stage) => {
  const { app, id } = await asked(stage, "approval_allow.jsonl")
  const second = await stage.window()
  await show(second, id)
  const no = choose(second, "no")
  choose(app, "yes")
  second.asks.deny(no)
  const elsewhere = (window: App) => notices(window).filter((text) => text.includes("answered in another window"))
  await until(() => [app, second].flatMap(elsewhere).length > 0, "the window that lost")
  await over(app, "I created")
  await over(second, "I created")
  expect([app, second].flatMap(elsewhere)).toHaveLength(1)
  expect(app.session.cards).toEqual([])
  expect(second.session.cards).toEqual([])
  // The one that did not lose is the one Claude heard.
  const won: Decision = elsewhere(second).length === 1 ? "allow" : "deny"
  expect(stage.told().map((t) => t.behavior)).toEqual([won])
})

for (const fate of ["lost", "unanswered"] as const) {
  staged(`a connection that drops with an answer ${fate}: Claude hears it once`, async (stage) => {
    const { app } = await asked(stage, "approval_deny.jsonl")
    let dropped = false
    app.watch.on(() => (dropped ||= app.status !== "connected"))
    const card = choose(app, "no")
    app.asks.change(card, { reason: "write it to docs/ instead" })
    stage.wire.next = { method: "approve", fate }
    app.asks.deny(card)
    await until(() => dropped, "the drop")
    await until(() => app.status === "connected" && app.session.cards.length === 0, "the answer")
    await over(app, "The file wasn't created.")
    expect(stage.told()).toMatchObject([{ behavior: "deny", message: expect.stringContaining("write it to docs/ instead") }])
  })
}

staged("the mode changes once Claude says so, also in the middle of a turn", async (stage) => {
  const { app, other, id } = await asked(stage, "approval_allow.jsonl")
  const mode = () => app.session.info!.mode
  const set = async (to: "default" | "plan" | "acceptEdits" | "auto") => {
    app.asks.setMode(to)
    // Not before the server says it.
    expect(mode()).not.toBe(to)
    await until(() => mode() === to && app.asks.mode.stage === "open", `the mode ${to}`)
    expect(app.asks.mode.said).toBeUndefined()
  }
  await until(() => app.asks.modes().choices.length > 1, "the modes")
  await set("plan")
  expect(app.session.cards).toHaveLength(1)
  await set("acceptEdits")
  await set("auto")
  choose(app, "yes")
  await over(app, "I created")
  // Another window's change shows here too.
  await other.select(id, { options: { mode: "default" } })
  await until(() => mode() === "default", "the other window's mode")
})

staged("a chat made in Claude Code goes on as one thread, with what was said, in the chat Claude knows", async (stage) => {
  const folder = smokeChat(stage.claude)
  const app = await stage.window()
  await app.threads.loadChats()
  const row = () => app.threads.chats?.find((chat) => chat.title === SMOKE_CHAT)
  const chat = row()!
  // Another window lists it too, before it is a thread.
  const other = await stage.other()
  await other.request({ type: "chats.list", cwd: folder, scope: "all" })
  await app.session.open({ chat_id: chat.id, cwd: chat.cwd, title: chat.title })
  expect(app.session.problem).toBeUndefined()
  const thread = app.session.info!.session_id
  expect(thread).toStartWith("h7://")
  expect(said(app, "user").length).toBeGreaterThan(0)
  expect(app.sends.blocked()).toBeUndefined()

  await app.link.request({ type: "session.send", session_id: thread, text: "go on", send_id: crypto.randomUUID() })
  await until(() => !busy(app) && said(app, "assistant").some((text) => text.includes("lantern")), "the answer")
  const args = JSON.parse(readFileSync(join(folder, "fake-claude.log"), "utf8").split("\n")[0]!) as string[]
  expect(args[args.indexOf("--resume") + 1]).toBe(chat.id)

  // Listed once, and the other window's row opens the same thread.
  await app.threads.loadChats()
  expect(row()?.id).not.toBe(chat.id)
  const again = await other.request({ type: "session.open", chat_id: chat.id, cwd: chat.cwd })
  expect(again.session.session_id).toBe(thread)
})
