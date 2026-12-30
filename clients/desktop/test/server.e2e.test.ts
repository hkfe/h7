// The page's code against the real h7-server, with fake-claude as `claude`.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { appendFileSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { Client, OpenError } from "../src/connection/client"
import { smokeChat } from "../scripts/smoke_chat"
import { CAPS } from "../src/connection/declare"
import { Link } from "../src/connection/link"
import type { OpenTransport } from "../src/connection/transport"
import { type ClientMessage, type Decision, PROTOCOL, type ServerMessage } from "../src/protocol"
import { App } from "../src/state/app"
import { pictured } from "../src/state/attachments"
import { ANSWER, smoke, SMOKE_MESSAGE, STATUS_SEGMENT, WRITTEN } from "../src/smoke"
import { agentOutcome, callState, launched, pendingCalls } from "../src/state/calls"
import { type Approval, approvalOptions, type Asking } from "../src/state/cards"
import { MODEL_FLOAT, pickModel } from "../src/state/models"
import type { Target } from "../src/state/session"
import { taskList } from "../src/state/tasks"
import { type Drawn, draw } from "../src/view/node"
import type { Item, Transcript } from "../src/view/transcript"
import { noNative } from "./sdk_fakes"
import { AskGate } from "./mock_gate"
import { socketTransport } from "./socket"

const SERVER = process.env.H7_SERVER
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "backends", "claude", "tests", "fixtures")
/** The chat id resume.jsonl reports. */
const CHAT = "00000000-0000-0000-0000-000000000000"
const exe = process.platform === "win32" ? ".exe" : ""

/** Waits longer than the unit tests do: a real process answers. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

/** A window's connections, which a test can cut. */
class Wire {
  /** The next message sent is the last thing before the cut: `lost` never gets to the server, `unanswered` gets no reply. */
  next: "lost" | "unanswered" | undefined
  /** What the page sent, also what never got there. */
  readonly sent: ClientMessage[] = []
  private end: (() => void) | undefined

  constructor(private readonly home: string) {}

  readonly open: OpenTransport = async (declared, handlers) => {
    let over = false
    const transport = await socketTransport(this.home)(declared, {
      message: (message) => over || handlers.message(message),
      closed: (error) => over || handlers.closed(error),
    })
    this.end = () => {
      over = true
      transport.close()
      handlers.closed(new Error("cut by the test"))
    }
    return {
      ...transport,
      send: (line) => {
        const message = JSON.parse(line) as ClientMessage
        this.sent.push(message)
        const cut = message.type === "session.send" ? this.next : undefined
        if (cut !== "lost") transport.send(line)
        if (!cut) return
        this.next = undefined
        // What comes back on this connection is not heard any more.
        over = true
        setTimeout(() => this.end!())
      },
    }
  }
}

/**
 * A connection with the core's rules for answers in front, as the mock has
 * them: what a window here sends would pass the core, whose dialogs are
 * answered yes. No first second: the clock runs ahead. `cut` ends the
 * connection around an answer: `before` the server gets it, or `after`,
 * with nothing of what the server said to it heard.
 */
function core(open: OpenTransport, cut: () => "before" | "after" | undefined): OpenTransport {
  return async (declared, handlers) => {
    let clock = 0
    const gate = new AskGate(() => (clock += 2000))
    let over = false
    /** The answer whose reply is not to be heard. */
    let deaf: { id: number; request: string } | undefined
    const drop = () => {
      over = true
      transport.close()
      handlers.closed()
    }
    const transport = await open(declared, {
      message(message) {
        if (over) return
        if (deaf && ((message.type === "ok" && message.id === deaf.id) || (message.type === "event" && message.event.kind === "approval_resolved" && message.event.request_id === deaf.request))) return drop()
        gate.heard(message)
        handlers.message(message)
      },
      closed: (error) => void (over || handlers.closed(error)),
    })
    return {
      ...transport,
      send(line) {
        const m = JSON.parse(line) as ClientMessage
        const ruling = m.type === "session.approve" ? gate.approve(m) : m.type === "session.answer" ? gate.answer(m) : m.type === "ui.reply" ? gate.pick(m) : undefined
        if (typeof ruling === "object" && "code" in ruling) {
          const refused: ServerMessage = { type: "error", id: m.id, ...ruling }
          return void setTimeout(() => over || handlers.message(refused))
        }
        if (m.type === "session.approve" || m.type === "session.answer") {
          const now = cut()
          if (now === "before") return void setTimeout(drop)
          if (now === "after") deaf = { id: m.id, request: m.request_id }
        }
        gate.sent(m)
        transport.send(line)
      },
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
  readonly cwd = join(this.temp, "chat")
  /** `CLAUDE_CONFIG_DIR`. */
  readonly claude = join(this.temp, "claude")
  readonly servers: ReturnType<typeof Bun.spawn>[] = []
  private readonly links: Link[] = []
  private readonly clients: Client[] = []

  constructor() {
    const fake = join(dirname(SERVER!), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)
    for (const dir of ["h7", "chat", "claude", "codex"]) mkdirSync(join(this.temp, dir))
    writeFileSync(join(this.home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
  }

  /** When the connection of a window ends, around its next answer. */
  cut: "before" | "after" | undefined

  /** Connects to a server that runs, never starting one. */
  readonly find = (open: OpenTransport = socketTransport(this.home)) => Client.connect(open)

  /** The same for a window, behind the core's rules. */
  private readonly findAsWindow = (open: OpenTransport) => {
    const once = () => {
      const { cut } = this
      this.cut = undefined
      return cut
    }
    return Client.connect(core(open, once))
  }

  /** Connects, starting the server when none listens, as the Rust core does. */
  readonly connect = (open?: OpenTransport): Promise<Client> => this.reach(() => this.find(open))

  private async reach(find: () => Promise<Client>): Promise<Client> {
    const deadline = Date.now() + 10_000
    let started = false
    for (;;) {
      try {
        return await find()
      } catch (error) {
        if (!(error instanceof OpenError) || error.kind !== "nothing_listens" || Date.now() > deadline) throw error
        if (!started) this.start()
        started = true
        await Bun.sleep(50)
      }
    }
  }

  /** A window: the page's state, on a link that reconnects as the real one does. */
  async window(wire = new Wire(this.home)): Promise<App> {
    const find = () => this.findAsWindow(wire.open)
    const connect = () => this.reach(find)
    const link = new Link(await connect(), { connect, find })
    this.links.push(link)
    const app = new App(link, noNative)
    await app.list()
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

  /** Another client, such as the terminal window: it may ask what the page may not. */
  async other(): Promise<Client> {
    const client = await this.connect()
    this.clients.push(client)
    return client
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

  /** The server dies as in a crash. */
  kill = () => void this.servers.at(-1)!.kill("SIGKILL")

  /** Waits until fake-claude is at its pause. */
  paused = () => until(() => existsSync(join(this.cwd, "fake-claude.reached")), "fake-claude to pause")

  /** fake-claude goes on from its pause. */
  go() {
    writeFileSync(join(this.cwd, "fake-claude.go"), "")
  }

  /** Chat `CHAT`, as Claude stores it for `cwd`. */
  stored() {
    const project = join(this.temp, "claude", "projects", realpathSync.native(this.cwd).replace(/[^A-Za-z0-9]/g, "-"))
    mkdirSync(project, { recursive: true })
    const user = { type: "user", message: { role: "user", content: "earlier question" }, cwd: this.cwd, sessionId: CHAT }
    const reply = { type: "assistant", message: { role: "assistant", content: [{ type: "text", text: "earlier answer" }] } }
    writeFileSync(join(project, `${CHAT}.jsonl`), `${JSON.stringify(user)}\n${JSON.stringify(reply)}\n`)
  }

  /** Waits until the server wrote thread `id` down, so the next one has it. */
  kept = (id: string) =>
    until(() => existsSync(join(this.home, "threads.json")) && readFileSync(join(this.home, "threads.json"), "utf8").includes(id), "the thread to be kept")

  private start() {
    const at = (name: string) => join(this.temp, name)
    this.servers.push(
      Bun.spawn([SERVER!], {
        env: {
          ...process.env,
          H7_HOME: this.home,
          H7_LOCK_DIR: at("locks"),
          CLAUDE_CONFIG_DIR: at("claude"),
          CODEX_HOME: at("codex"),
          H7_DISCORD_IPC: at("no-discord"),
          H7_NOTIFY_SINK: at("notes.jsonl"),
          H7_TEST_MEMORY: "normal",
        },
        stdio: ["ignore", "ignore", "ignore"],
        windowsHide: true,
      }),
    )
  }

  /** `h7 stop`, from another window. */
  async stop() {
    const other = await this.find()
    await other.request({ type: "server.stop" })
    other.close()
  }

  async close() {
    for (const link of this.links) link.close()
    for (const client of this.clients) client.close()
    // A fake-claude still at its pause would wait there for good.
    if (existsSync(this.cwd)) this.go()
    await this.stop().catch(() => {})
    for (const server of this.servers) {
      if (server.exitCode === null && server.signalCode === null) server.kill()
      await server.exited
    }
    rmSync(this.temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
}

const plain = (d: Drawn): string => (d.text ?? "") + d.children.map(plain).join("")

/** The status plugin's segment, drawn; none while the server has not mounted it. */
function statusText(app: App): string | undefined {
  const view = app.views.segments("status").find((v) => v.view.startsWith("status/"))
  return view && plain(draw(view.tree, { rows: 1 }))
}

/** Puts the window on a new thread whose model is known: the status plugin draws nothing without. */
async function openThread(link: Link, cwd: string): Promise<string> {
  const { session } = await link.request({ type: "session.open", cwd })
  await link.request({ type: "session.set_model", session_id: session.session_id, model: "opus" })
  return session.session_id
}

test.skipIf(!SERVER)(
  "it lists threads, draws the status plugin's segment, and comes back after the server died",
  async () => {
    const stage = new Stage()
    let link: Link | undefined
    let other: Client | undefined
    try {
      link = new Link(await stage.connect(), { connect: () => stage.connect(), find: () => stage.find() })
      const app = new App(link)
      expect(link.caps.toSorted()).toEqual(CAPS.toSorted())
      expect(app.protocol).toBe(PROTOCOL)
      expect(app.serverVersion).toMatch(/^\d+\.\d+\.\d+/)
      await app.list()
      expect(app.sessions).toEqual([])
      expect(statusText(app)).toBeUndefined()

      const mine = await openThread(link, stage.cwd)
      await until(() => !!statusText(app), "the status segment")
      expect(statusText(app)).toBe("opus")
      // Another window's thread comes by itself, and a new list has both.
      other = await stage.find()
      const theirs = (await other.request({ type: "session.open", cwd: stage.cwd })).session.session_id
      await until(() => app.sessions.length === 2, "the other window's thread")
      await app.list()
      expect(app.sessions.map((s) => s.session_id).toSorted()).toEqual([mine, theirs].toSorted())

      // The server dies: the views go, and a new server takes its place.
      const epoch = link.epoch
      stage.servers[0]!.kill("SIGKILL")
      await until(() => app.status === "reconnecting", "the drop")
      expect(app.views.size).toBe(0)
      await until(() => app.status === "connected" && app.listed, "the reconnect")
      expect(stage.servers).toHaveLength(2)
      expect(link.epoch).toBeGreaterThan(epoch)
      // The new connection mounts its own views.
      await openThread(link, stage.cwd)
      await until(() => statusText(app) === "opus", "the status segment again")
    } finally {
      link?.close()
      other?.close()
      await stage.close()
    }
  },
  40_000,
)

test.skipIf(!SERVER)(
  "after h7 stop it starts no server, and finds the next one",
  async () => {
    const stage = new Stage()
    let link: Link | undefined
    try {
      link = new Link(await stage.connect(), { connect: () => stage.connect(), find: () => stage.find() })
      const app = new App(link)
      await app.list()
      const epoch = link.epoch

      await stage.stop()
      expect(await stage.servers[0]!.exited).toBe(0)
      await until(() => app.status === "stopped", "the window to see the stop")
      // Long enough for several tries: none may start a server.
      await Bun.sleep(1000)
      expect(stage.servers).toHaveLength(1)
      expect(app.status).toBe("stopped")

      // Someone starts it again: the window finds it.
      ;(await stage.connect()).close()
      await until(() => app.status === "connected" && app.listed, "the reconnect")
      expect(stage.servers).toHaveLength(2)
      expect(link.epoch).toBeGreaterThan(epoch)
    } finally {
      link?.close()
      await stage.close()
    }
  },
  40_000,
)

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
    40_000,
  )
}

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
const said = (app: App, kind: "user" | "assistant") => items(app).flatMap((i) => (i.kind === kind ? [i.text] : []))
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
  const send = (text: string) => other.request({ type: "session.send", session_id: id, text })
  const approve = (request_id: string) => other.request({ type: "session.approve", session_id: id, request_id, decision: "allow" })
  return { other, id, send, approve }
}

staged("a turn another window sends shows live, the same as a window that comes in the middle or after it", async (stage) => {
  // After line 32 part of the answer has streamed, and none of it is whole.
  const { id, send, approve } = await playing(stage, "steer.jsonl", 32)
  const live = await stage.window()
  await show(live, id)
  await send("write one.txt")
  await until(() => live.session.cards.length === 1, "the approval")
  const card = live.session.cards[0]!
  expect(card).toMatchObject({ kind: "approval", tool: "Bash", input: { command: "echo one > one.txt" } })
  // The list comes after the turn's events, here and at its end.
  await until(() => live.session.info?.waiting === true, "the list to say that it waits")
  // A window that comes now has the card too.
  const second = await stage.window()
  await show(second, id)
  expect(second.session.cards.map((c) => c.requestId)).toEqual([card.requestId])

  await approve(card.requestId)
  await until(() => live.session.cards.length === 0 && second.session.cards.length === 0, "the card to go in both")
  await stage.paused()
  const writing = (app: App) => items(app).findLast((i) => i.kind === "assistant")
  await until(() => writing(live) !== undefined, "the start of the answer")
  expect(writing(live)).toMatchObject({ done: false })
  const third = await stage.window()
  await show(third, id)
  expect(plainly(third.session.page!.transcript)).toEqual(plainly(live.session.page!.transcript))

  stage.go()
  await until(() => [live, second, third].every((app) => !busy(app) && writing(app)?.done), "the end of the turn")
  expect(said(live, "user")).toEqual(["write one.txt"])
  expect(said(live, "assistant")).toEqual(["done\n\npineapple"])
  const after = await stage.window()
  await show(after, id)
  for (const app of [second, third, after]) expect(plainly(app.session.page!.transcript)).toEqual(plainly(live.session.page!.transcript))
  expect(live.session.turn.started).toBeUndefined()
})

staged("a subagent's page is the same live and fetched, and its ask is a card of its own", async (stage) => {
  const { id, send, approve } = await playing(stage, "subagents.jsonl")
  const live = await stage.window()
  await show(live, id)
  await send("audit it")
  await until(() => live.session.cards.length === 1, "the subagent's approval")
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
  await until(() => live.session.cards.length === 1, "the subagent's approval")
  expect(call(live)).toMatchObject({ launched: true, state: "waiting" })
  const late = await stage.window()
  await show(late, id)
  expect(call(late)).toMatchObject({ launched: true, state: "waiting" })
  await approve(live.session.cards[0]!.requestId)
  await until(() => [live, late].every((app) => app.session.agents[0]?.ended_at !== undefined), "the subagent to end")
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
    await until(() => app.session.agents[0]?.ended_at !== undefined, "the subagent to end")
    const agent = app.session.agents[0]!
    expect(callState(app.session.page!.transcript.tool(agent.id)!, agent, undefined)).toBe("failed")
  })
}

staged("a question is a card, and goes once it is answered elsewhere", async (stage) => {
  const { other, id, send } = await playing(stage, "ask_user_question.jsonl")
  const app = await stage.window()
  await show(app, id)
  await send("a project, please")
  await until(() => app.session.cards.length === 1, "the question")
  const card = app.session.cards[0]!
  if (card.kind !== "question") throw new Error("not a question")
  expect(card.questions[0]!.question).toBe("What should the project be?")
  const answers = { [card.questions[0]!.question]: card.questions[0]!.options[0]!.label }
  await other.request({ type: "session.answer", session_id: id, request_id: card.requestId, answers })
  await until(() => app.session.cards.length === 0, "the card to go")
})

staged("a server that dies in the middle of a turn: the window comes back to its thread, each message once, and follows the next turn", async (stage) => {
  stage.stored()
  // After line 5 the answer streams, and is not whole.
  stage.plays("resume.jsonl", 5)
  const app = await stage.window()
  await app.threads.loadChats()
  const chat = app.threads.chats?.find((c) => c.id === CHAT)
  expect(chat).toBeDefined()
  await app.session.open({ chat_id: CHAT, cwd: chat!.cwd, title: chat!.title })
  expect(said(app, "user")).toEqual(["earlier question"])
  expect(said(app, "assistant")).toEqual(["earlier answer"])
  const id = app.session.info!.session_id
  const first = await stage.other()
  await first.request({ type: "session.open", session_id: id, chat_id: CHAT, cwd: stage.cwd })
  await first.request({ type: "session.send", session_id: id, text: "in the middle" })
  await until(() => busy(app) && said(app, "user").length === 2, "the turn")
  await stage.paused()
  await stage.kept(id)

  stage.servers[0]!.kill("SIGKILL")
  await until(() => app.status === "reconnecting", "the drop")
  // What was shown stays while there is no link.
  expect(said(app, "user")).toEqual(["earlier question", "in the middle"])
  stage.go()
  rmSync(join(stage.cwd, "fake-claude.chaos.json"))
  await until(() => app.status === "connected" && app.listed && !busy(app), "the reconnect")
  expect(app.session.problem).toBeUndefined()
  expect(app.session.info?.chat_id).toBe(CHAT)
  expect(said(app, "user").filter((t) => t === "earlier question")).toHaveLength(1)

  const next = await stage.other()
  const now = app.session.info!.session_id
  await next.request({ type: "session.open", session_id: now, chat_id: CHAT, cwd: stage.cwd })
  await next.request({ type: "session.send", session_id: now, text: "after the crash" })
  await until(() => said(app, "user").includes("after the crash") && !busy(app), "the next turn")
  expect(said(app, "user").filter((t) => t === "after the crash")).toHaveLength(1)
  const fresh = await stage.window()
  await show(fresh, now)
  expect(plainly(fresh.session.page!.transcript)).toEqual(plainly(app.session.page!.transcript))
})

staged("switching threads and back misses nothing, and a thread closed elsewhere leaves the home screen", async (stage) => {
  const { other, id, send } = await playing(stage, "text.jsonl")
  const second = (await (await stage.other()).request({ type: "session.open", cwd: stage.cwd })).session.session_id
  const app = await stage.window()
  await show(app, id)
  await show(app, second)
  // Nobody of this window is on the first while its turn runs.
  await send("while you are away")
  await until(() => app.threads.get(id)?.busy === false && !!app.threads.get(id)?.chat_id, "the turn, in the list")
  expect(items(app)).toEqual([])
  // Two opens at once: the last one asked for shows, whole.
  void app.session.open(target(app, second))
  await show(app, id)
  expect(said(app, "user")).toEqual(["while you are away"])
  expect(said(app, "assistant")).toHaveLength(1)

  await other.request({ type: "session.close", session_id: id })
  await until(() => app.session.info === undefined, "the home screen")
  expect(app.session.page).toBeUndefined()
  expect(app.session.problem).toBeTruthy()
  expect(app.threads.get(id)).toBeUndefined()
})

/** The models plugin's list in this window, its title and its rows' ids; none while it is closed. */
function list(app: App) {
  const view = app.views.floats().find((v) => v.view.startsWith(MODEL_FLOAT))
  const [title, rows] = view?.tree.c ?? []
  if (!view) return undefined
  const ids = (rows?.p?.items as { id: string }[]).map((item) => item.id)
  return { title: title?.p?.text, ids, selected: rows?.p?.selected }
}

staged("the model and the effort are chosen from the models plugin's list, and every window and a later one has them", async (stage) => {
  const { id } = await playing(stage, "text.jsonl")
  const app = await stage.window()
  const other = await stage.window()
  await show(app, id)
  await show(other, id)
  await pickModel(app)
  await until(() => list(app)?.title === "model", "the models")
  expect(list(app)!.ids).toEqual(expect.arrayContaining(["opus", "sonnet"]))
  // Only the window that asked has it.
  expect(list(other)).toBeUndefined()

  await app.models.choose("sonnet")
  await until(() => list(app)?.title === "effort", "the efforts")
  await until(() => app.session.info?.model === "sonnet" && other.session.info?.model === "sonnet", "the model, in both windows")
  expect(list(app)!.ids).toContain("high")
  await app.models.choose("high")
  await until(() => list(app) === undefined && other.session.info?.effort === "high" && app.session.info?.effort === "high", "the effort, in both windows")
  await until(() => app.tells.now !== undefined, "what the plugin says of it")
  expect(app.tells.now?.text).toContain("effort high")
  expect(other.tells.now).toBeUndefined()
  await until(() => statusText(app) === "sonnet high", "the status bar")

  const late = await stage.window()
  await show(late, id)
  expect(late.session.info).toMatchObject({ model: "sonnet", effort: "high", mode: "default" })
  // The list opens on what is set.
  await pickModel(late)
  await until(() => list(late)?.selected === "sonnet", "the list, on the model it has")
})

staged("the list of modes has the model list's id: the window closes it and the mode stays", async (stage) => {
  const { id } = await playing(stage, "text.jsonl")
  const app = await stage.window()
  await show(app, id)
  // The Rust core refuses this one; here nothing stands between.
  await app.link.request({ type: "command.run", session_id: id, cwd: stage.cwd, name: "mode", args: "" })
  await until(() => app.tells.now !== undefined && list(app) === undefined, "the window to close it")
  expect(app.session.info?.mode).toBe("default")
  // The next one is the model's again.
  await pickModel(app)
  await until(() => list(app)?.title === "model", "the models")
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
  await until(() => live.session.cards.length === 1 && live.session.agents[0]?.state === "waiting", "the subagent's approval")
  const waiting = { done: 0, all: 2, rows: ["in_progress Auditing the auth module", "needs audit the auth module", "pending write the release notes"] }
  expect(tasks(live)).toEqual(waiting)
  const late = await stage.window()
  await show(late, id)
  expect(tasks(late)).toEqual(waiting)
  expect(late.session.agents[0]!.todos.map((todo) => todo.status)).toEqual(["completed", "in_progress", "pending"])

  await approve(live.session.cards[0]!.requestId)
  await until(() => [live, late].every((app) => !busy(app) && app.session.agents[0]?.state === "done"), "the end of the turn")
  const after = await stage.window()
  await show(after, id)
  for (const app of [live, late, after]) {
    const [agent] = app.session.agents
    // Its own todos and the calls it made, not the main chat's.
    expect(agent).toMatchObject({ n: 1, state: "done", tools: 2 })
    expect(agent!.result).toMatch(/^The auth module is fine[^\n]*$/)
    expect(agent!.tokens).toBeGreaterThan(0)
    expect(agent).toEqual(live.session.agents[0]!)
    expect(tasks(app)).toEqual({ ...waiting, rows: waiting.rows.with(1, "done audit the auth module") })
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

/** A window on the home screen, the stage's folder chosen: one the server named, as it does of a stored chat. */
async function home(stage: Stage, wire?: Wire): Promise<App> {
  stage.stored()
  const app = await stage.window(wire)
  await app.threads.loadChats()
  app.folders.choose(app.threads.chats!.find((chat) => chat.id === CHAT)!.cwd)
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

staged("a first message on the home screen starts a thread, shows at once, and its reply streams to its end", async (stage) => {
  stage.answers(2, true)
  const app = await home(stage)
  const faults = watched(app, "hello there")
  await enter(app, "hello there")
  expect(app.session.info).toBeDefined()
  expect(app.composer.draft.text).toBe("")
  // Sent: it shows, by the window's own row until the server's comes.
  expect([...said(app, "user"), ...app.sends.shown().map((one) => one.message.text)]).toEqual(["hello there"])
  await stage.paused()
  await until(() => items(app).some((i) => i.kind === "assistant"), "the reply to begin")
  expect(items(app).findLast((i) => i.kind === "assistant")).toMatchObject({ text: "lantern", done: false })
  expect(said(app, "user")).toEqual(["hello there"])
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
  // The record has only its start: the box gets all of it.
  expect(app.sends.queue()[0]!.cut).toBe(true)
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

staged("a steered message goes first in the queue, answers no card, and the chat says why: this agent takes none into a turn", async (stage) => {
  const { app } = await asked(stage, "steer.jsonl")
  await enter(app, "later")
  await until(() => queue(app).length === 1, "the queue")
  app.composer.type("also the docs")
  await app.composer.enter(true)
  expect(app.composer.draft.text).toBe("")
  await until(() => queue(app).length === 2 && app.sends.all.length === 0, "it in the queue")
  expect(queue(app)).toEqual(["also the docs", "later"])
  await until(() => items(app).some((i) => i.kind === "notice" && i.text.startsWith("Queued first: this CLI cannot take a message")), "the reason")
  expect([app.session.cards.length, stage.told()]).toEqual([1, []])
  choose(app, "yes")
  await until(() => stage.got().length >= 2, "the next turn")
  expect(stage.got().slice(0, 2)).toEqual(["go on", "also the docs"])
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

staged("Stop ends the turn and makes the queue wait; one sent now goes on with it", async (stage) => {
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
  await until(() => said(app, "user").length === 2 && settled(app), "the new message's turn")
  expect(queue(app)).toEqual(["one (waits)", "two (waits)"])
  expect(await app.sends.sendNow(app.sends.queue()[1]!)).toBe("done")
  await until(() => queue(app).length === 0 && settled(app) && said(app, "assistant").length === 4, "the rest")
  expect(stage.got()).toEqual(["run", "ahead", "two", "one"])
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
  staged(`a connection that drops with a message ${fate}: it is sent once, and never lost`, async (stage) => {
    stage.answers(4)
    const wire = new Wire(stage.home)
    const app = await home(stage, wire)
    await enter(app, "first")
    await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
    // The drop is over in a moment. Nobody can say yet what became of the message: it is somewhere the user sees.
    const seen: boolean[] = []
    app.watch.on(() => app.status === "reconnecting" && setTimeout(() => seen.push(app.composer.draft.text === "in flight" || app.sends.shown().length === 1 || said(app, "user").includes("in flight"))))
    wire.next = fate
    await enter(app, "in flight")
    await until(() => seen.length > 0, "the drop")
    expect(seen).not.toContain(false)
    await until(() => app.status === "connected" && app.listed && !app.session.opening, "the reconnect")
    if (fate === "lost") {
      await until(() => app.composer.draft.text === "in flight", "the message back in the box")
      expect(stage.got()).toEqual(["first"])
      await app.composer.enter()
    }
    await until(() => said(app, "user").includes("in flight") && settled(app), "its turn")
    expect(app.composer.draft.text).toBe("")
    expect(count(said(app, "user"), "in flight")).toBe(1)
    expect(stage.got()).toEqual(["first", "in flight"])
    // Sent again, it went under the id it had.
    const ids = wire.sent.flatMap((m) => (m.type === "session.send" && m.text === "in flight" ? [m.send_id] : []))
    expect(new Set(ids).size).toBe(1)
    expect(ids).toHaveLength(fate === "lost" ? 2 : 1)
  })
}

for (const when of ["with a message in flight", "once Claude has the message"]) {
  staged(`a server killed ${when}: the words are in the chat or in the box, and Claude never gets them twice unasked`, async (stage) => {
    stage.answers(4)
    const wire = new Wire(stage.home)
    const app = await home(stage, wire)
    await enter(app, "first")
    await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
    await stage.kept(app.session.info!.session_id)
    app.composer.type("in flight")
    const sending = app.composer.enter()
    if (when === "once Claude has the message") await until(() => stage.got().includes("in flight"), "Claude to have it")
    stage.kill()
    await sending
    await until(() => app.status === "reconnecting", "the drop")
    await until(() => app.status === "connected" && app.listed && !app.session.opening && !busy(app), "the reconnect")
    expect(app.session.info?.chat_id).toBe(CHAT)
    expect(stage.servers).toHaveLength(2)
    const [inBox, inChat] = [app.composer.draft.text === "in flight", said(app, "user").includes("in flight")]
    expect(inBox || inChat).toBe(true)
    expect(count(stage.got(), "in flight")).toBeLessThanOrEqual(1)
    if (!inBox) return
    // As often as it takes, but by the user's own Enter: the server says what became of it.
    const before = count(stage.got(), "in flight")
    await app.composer.enter()
    await until(() => app.sends.shown().length === 0 && !busy(app), "the server's word")
    expect(count(stage.got(), "in flight")).toBeLessThanOrEqual(before + 1)
    if (count(stage.got(), "in flight") === before) expect(app.composer.said).toBeDefined()
  })
}

staged("a server killed with messages in the queue: they wait in the thread that comes back, each once", async (stage) => {
  stage.answers(1, true)
  const app = await home(stage)
  await enter(app, "run")
  await stage.paused()
  for (const text of ["one", "two"]) await enter(app, text)
  await until(() => queue(app).length === 2 && app.sends.shown().length === 0, "the queue")
  app.composer.type("not sent yet")
  stage.kill()
  await until(() => app.status === "reconnecting", "the drop")
  stage.go()
  stage.answers(4)
  await until(() => app.status === "connected" && app.listed && !app.session.opening && !busy(app), "the reconnect")
  expect(app.composer.draft.text).toBe("not sent yet")
  expect(queue(app)).toEqual(["one (waits)", "two (waits)"])
  expect(await app.sends.sendNow(app.sends.queue()[0]!)).toBe("done")
  await until(() => queue(app).length === 0 && settled(app) && said(app, "user").includes("two"), "both turns")
  for (const text of ["one", "two"]) expect(count(stage.got(), text)).toBe(1)
})

staged("a thread another window closes gives its draft back, for Up to bring", async (stage) => {
  stage.answers(1)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && said(app, "assistant").length === 1, "the first turn")
  app.composer.type("half a thought")
  const other = await stage.other()
  await other.request({ type: "session.close", session_id: app.session.info!.session_id })
  await until(() => app.session.info === undefined, "the home screen")
  if (app.composer.draft.text !== "half a thought") app.composer.up()
  expect(app.composer.draft.text).toBe("half a thought")
})

staged("H7's commands run in the thread, those of the terminal stay in the box, and Claude's go to Claude", async (stage) => {
  stage.answers(3)
  const app = await home(stage)
  await enter(app, "first")
  await until(() => settled(app) && !!app.session.info?.chat_id, "the first turn")
  await enter(app, "/rename A better name")
  await until(() => app.session.info?.name === "A better name", "the name")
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

staged("a config with bypass permissions: the first message goes only once the user has seen it", async (stage) => {
  appendFileSync(join(stage.home, "config.toml"), 'permission_mode = "bypassPermissions"\n')
  stage.answers(1)
  const app = await home(stage)
  await enter(app, "first")
  expect(app.session.info?.mode).toBe("bypassPermissions")
  expect(app.composer.said?.text).toContain("bypass permissions")
  expect([app.composer.draft.text, stage.got()]).toEqual(["first", []])
  await app.composer.enter()
  await until(() => settled(app) && said(app, "assistant").length === 1, "the turn")
  expect(stage.got()).toEqual(["first"])
})

staged("the smoke run writes one message in the folder made for it, and none without", async (stage) => {
  const run = async () => {
    const app = await stage.window()
    const text = (selector: string) => ({ [STATUS_SEGMENT]: statusText(app), [WRITTEN]: said(app, "user")[0], [ANSWER]: said(app, "assistant")[0] })[selector]
    const results: [boolean, string][] = []
    await smoke({ app: () => app, failed: () => undefined, text, done: async (ok, detail) => results.push([ok, detail]), timeoutMs: 10_000 })
    return results
  }
  const [[ok, why]] = (await run()) as [[boolean, string]]
  expect([ok, why]).toEqual([false, expect.stringContaining("nothing was sent")])
  const folder = smokeChat(stage.claude)
  expect(await run()).toEqual([[true, expect.stringMatching(/status segment ".+", reply "lantern"$/)]])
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

/** Chooses the front approval's yes, no or "don't ask again" in `scope`, as a press on its row. */
function choose(app: App, answer: "yes" | "no" | "always", scope?: "session" | "folder" | "global") {
  const card = approval(app)
  const option = approvalOptions(card).find((o) => o.answer === answer && o.scope === scope)
  if (!option) throw new Error(`no ${answer} ${scope ?? ""} offered`)
  app.asks.choose(card, option)
  return card
}

/** Waits for the front card, then for the end of the turn. */
const waits = (app: App, cards = 1) => until(() => app.session.cards.length === cards, `${cards} cards`)
const over = (app: App, last: string) => until(() => !busy(app) && said(app, "assistant").some((text) => text.includes(last)), "the end of the turn")
const notices = (app: App) => items(app).flatMap((i) => (i.kind === "notice" ? [i.text] : []))

/** A window on a new thread that plays `fixture`, once a message went to it. */
async function asked(stage: Stage, fixture: string) {
  const thread = await playing(stage, fixture)
  const app = await stage.window()
  await show(app, thread.id)
  await thread.send("go on")
  await until(() => app.session.cards.length > 0, "the card")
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
  expect(app.session.info?.waiting).toBe(true)
  app.asks.deny(choose(app, "no"))
  await over(app, "Both ran.")
  expect(stage.told().map((t) => t.behavior)).toEqual(["allow", "deny"])
})

staged("don't ask again for the session: the next call the rule covers runs by itself, there only", async (stage) => {
  const { app, other } = await asked(stage, "approval_always.jsonl")
  expect(approval(app)).toMatchObject({ always: expect.stringContaining("cargo test"), scopes: ["session", "folder", "global"] })
  const seen: string[] = []
  app.session.watch.on(() => seen.push(...app.session.cards.map((c) => c.requestId)))
  const first = choose(app, "always", "session")
  await over(app, "Both ran.")
  expect(seen.filter((id) => id !== first.requestId)).toEqual([])
  expect(stage.told().map((t) => t.behavior)).toEqual(["allow", "allow"])
  // Another thread in the folder asks.
  const next = (await other.request({ type: "session.open", cwd: stage.cwd })).session.session_id
  await show(app, next)
  await other.request({ type: "session.send", session_id: next, text: "again" })
  await waits(app)
})

staged("don't ask again covers the parallel call that waits already", async (stage) => {
  const { app } = await asked(stage, "approval_parallel.jsonl")
  await waits(app, 2)
  choose(app, "always", "session")
  await over(app, "Both ran.")
  expect(app.session.cards).toEqual([])
  expect(stage.told().map((t) => t.behavior)).toEqual(["allow", "allow"])
})

for (const scope of ["folder", "global"] as const) {
  staged(`don't ask again kept ${scope === "folder" ? "for the folder" : "everywhere"} holds in a new thread${scope === "folder" ? ", and not in another folder" : " in another folder too"}`, async (stage) => {
    const { app, other } = await asked(stage, "approval_always.jsonl")
    choose(app, "always", scope)
    await over(app, "Both ran.")
    const elsewhere = stage.folder("elsewhere")
    stage.plays("approval_always.jsonl", undefined, elsewhere)
    const run = async (cwd: string) => {
      const id = (await other.request({ type: "session.open", cwd })).session.session_id
      await show(app, id)
      await other.request({ type: "session.send", session_id: id, text: "again" })
    }
    await run(stage.cwd)
    await over(app, "Both ran.")
    expect(stage.told().map((t) => t.behavior)).toEqual(["allow", "allow", "allow", "allow"])
    await run(elsewhere)
    if (scope === "folder") await waits(app)
    else {
      await over(app, "Both ran.")
      expect(stage.told(elsewhere).map((t) => t.behavior)).toEqual(["allow", "allow"])
    }
  })
}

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

staged("questions dismissed tell Claude so", async (stage) => {
  const { app } = await asked(stage, "ask_user_question.jsonl")
  app.asks.step(asking(app), () => "cancel")
  await waits(app, 0)
  await until(() => stage.told().length === 1, "Claude to hear it")
  expect(stage.told()).toMatchObject([{ behavior: "deny", message: "The user dismissed the questions." }])
})

staged("a subagent's ask is answered from the main thread, and the subagent goes on", async (stage) => {
  const { app } = await asked(stage, "subagents.jsonl")
  const late = await stage.window()
  await show(late, app.session.info!.session_id)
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
  await until(() => app.session.agents[0]?.ended_at !== undefined, "the subagent to end")
  expect(app.session.agents[0]!.state).toBe("done")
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

staged("a connection that drops before the answer got through: the card is back with the draft, and is answered again", async (stage) => {
  const { app } = await asked(stage, "approval_deny.jsonl")
  const card = choose(app, "no")
  app.asks.change(card, { reason: "write it to docs/ instead" })
  stage.cut = "before"
  app.asks.deny(card)
  await until(() => app.asks.of(card).stage === "open", "the answer to be given up")
  expect(app.asks.of(card).said?.kind).toBe("link")
  await until(() => app.status === "connected" && app.session.info?.waiting === true && app.session.cards.length === 1, "the card again")
  expect(stage.told()).toEqual([])
  const again = approval(app)
  expect(again.requestId).toBe(card.requestId)
  expect(app.asks.of(again)).toMatchObject({ shows: "reason", reason: "write it to docs/ instead", stage: "open" })
  // Sent only once the thread is open on the new connection: the core refuses it before.
  await until(() => {
    if (app.session.cards.length > 0 && app.asks.of(again).stage === "open") app.asks.deny(again)
    return app.session.cards.length === 0
  }, "the answer")
  await over(app, "The file wasn't created.")
  expect(stage.told()).toMatchObject([{ behavior: "deny", message: expect.stringContaining("write it to docs/ instead") }])
})

staged("a connection that drops after the answer got through: the card is gone, and Claude heard it once", async (stage) => {
  const { app } = await asked(stage, "approval_allow.jsonl")
  stage.cut = "after"
  let dropped = false
  app.watch.on(() => (dropped ||= app.status !== "connected"))
  const card = choose(app, "yes")
  await until(() => dropped, "the drop")
  await until(() => app.status === "connected" && app.session.cards.length === 0, "the thread again")
  await over(app, "I created")
  expect(app.asks.of(card).stage).toBe("open")
  expect(stage.told().map((t) => t.behavior)).toEqual(["allow"])
})

staged("the mode changes once Claude says so, also in the middle of a turn and out of bypass", async (stage) => {
  const { app, other, id } = await asked(stage, "approval_allow.jsonl")
  const mode = () => app.session.info!.mode
  const set = async (to: "default" | "plan" | "acceptEdits" | "auto") => {
    app.asks.setMode(to)
    // Not before the server says it.
    expect(mode()).not.toBe(to)
    await until(() => mode() === to && app.asks.mode.stage === "open", `the mode ${to}`)
    expect(app.asks.mode.said).toBeUndefined()
  }
  await set("plan")
  expect(app.session.cards).toHaveLength(1)
  await set("acceptEdits")
  await set("auto")
  choose(app, "yes")
  await over(app, "I created")
  await other.request({ type: "session.set_mode", session_id: id, mode: "bypassPermissions" })
  await until(() => mode() === "bypassPermissions", "bypass")
  await set("default")
})

staged("the server's question whether to trust a folder comes to the window, and its answer is kept", async (stage) => {
  const other = await stage.other()
  const open = async (cwd: string) => (await other.request({ type: "session.open", cwd })).session.session_id
  const folders = ["trusted", "not-trusted"].map((name) => {
    const folder = stage.folder(name)
    mkdirSync(join(folder, ".claude"))
    writeFileSync(join(folder, ".claude", "settings.json"), "{}")
    return folder
  })
  const app = await stage.window()
  await show(app, await open(stage.cwd))
  expect(app.asks.picks).toEqual([])
  for (const [i, folder] of folders.entries()) {
    await show(app, await open(folder))
    await until(() => app.asks.picks.length === 1, "the question")
    expect(app.asks.picks[0]!.title).toContain(folder)
    app.asks.trust(app.asks.picks[0]!, i === 0 ? 0 : 1)
    await until(() => app.asks.picks.length === 0, "the answer")
    await until(() => notices(app).some((text) => text.startsWith(i === 0 ? "trusted " : "not loading ")), "the server's word on it")
  }
  const kept = readFileSync(join(stage.home, "trusted.json"), "utf8")
  expect(kept).toMatch(/[\\/]trusted"/)
  expect(kept).not.toContain("not-trusted")
})

/** A window on the home screen that has never shown a thread, for `folder`. */
async function onFirst(stage: Stage, folder: string): Promise<App> {
  const app = await stage.window()
  app.folders.choose(folder)
  return app
}

/** Answers the question whether to trust `folder`, the only one there, once the server has asked it. */
async function trusts(app: App, folder: string, yes: boolean) {
  await until(() => app.asks.picks.length === 1, "the question")
  expect(app.asks.picks[0]!.folder).toBe(folder)
  app.asks.trust(app.asks.picks[0]!, yes ? 0 : 1)
  await until(() => app.asks.picks.length === 0, "the answer")
}

for (const yes of [true, false]) {
  staged(`the first folder of a window is asked about before Claude starts there, which has its settings after a ${yes ? "yes" : "no"} ${yes ? "" : "not"}`, async (stage) => {
    const folder = stage.folder("first")
    mkdirSync(join(folder, ".h7"))
    writeFileSync(join(folder, ".h7", "env.toml"), '[vars]\nH7_TEST_FOLDER = "set"\n')
    writeFileSync(join(folder, "fake-claude.log-env"), "H7_TEST_FOLDER\n")
    stage.plays("text.jsonl", undefined, folder)
    const app = await onFirst(stage, folder)
    app.composer.type("hello")
    await app.composer.enter()
    // Nothing runs there yet, and the words wait in the box.
    expect(app.session.info).toBeUndefined()
    expect(app.composer.draft.text).toBe("hello")
    await trusts(app, folder, yes)
    await app.composer.enter()
    await over(app, "pong")
    const env = readFileSync(join(folder, "fake-claude.log"), "utf8").split("\n").filter((line) => line.includes("H7_TEST_FOLDER")).at(-1)
    expect(env?.includes("set") ?? false).toBe(yes)
    expect(existsSync(join(stage.home, "trusted.json"))).toBe(yes)
    // Answered: another window is not asked about it.
    const next = await onFirst(stage, folder)
    await next.meet(folder)
    expect(next.asks.picks).toEqual([])
  })
}

staged("Codex asks for the first folder of a window with the message it refuses, and takes it once the folder is trusted", async (stage) => {
  const fake = join(dirname(SERVER!), `fake-claude${exe}`)
  const config = join(stage.home, "config.toml")
  writeFileSync(config, `default_backend = "codex"\n${readFileSync(config, "utf8")}\n[backends.codex]\nenabled = true\nprogram = ${JSON.stringify(fake)}\n`)
  const folder = stage.folder("first")
  const app = await onFirst(stage, folder)
  for (const yes of [false, true]) {
    app.composer.type("hello codex")
    await app.composer.enter()
    await trusts(app, folder, yes)
    await until(() => app.composer.draft.text === "hello codex", "the words back in the box")
  }
  await app.composer.enter()
  await over(app, "Codex echo: hello codex")
})
