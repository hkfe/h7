// The page's code against the real h7-server, with fake-claude as `claude`.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { Client, OpenError } from "../src/connection/client"
import { CAPS } from "../src/connection/declare"
import { Link } from "../src/connection/link"
import type { OpenTransport } from "../src/connection/transport"
import { type ClientMessage, type Decision, PROTOCOL, type ServerMessage } from "../src/protocol"
import { App } from "../src/state/app"
import { agentOutcome, callState, launched, pendingCalls } from "../src/state/calls"
import { type Approval, approvalOptions, type Asking } from "../src/state/cards"
import type { Target } from "../src/state/session"
import { type Drawn, draw } from "../src/view/node"
import type { Item, Transcript } from "../src/view/transcript"
import { AskGate } from "./mock_gate"
import { socketTransport } from "./socket"

const SERVER = process.env.H7_SERVER
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "h7-claude", "tests", "fixtures")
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
        if (ruling && "code" in ruling) {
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
  readonly find = () => Client.connect(socketTransport(this.home))

  /** The same for a window, behind the core's rules. */
  private readonly findAsWindow = () => {
    const once = () => {
      const { cut } = this
      this.cut = undefined
      return cut
    }
    return Client.connect(core(socketTransport(this.home), once))
  }

  /** Connects, starting the server when none listens, as the Rust core does. */
  readonly connect = (): Promise<Client> => this.reach(this.find)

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
  async window(): Promise<App> {
    const connect = () => this.reach(this.findAsWindow)
    const link = new Link(await connect(), { connect, find: this.findAsWindow })
    this.links.push(link)
    const app = new App(link)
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

  /** Another client, such as the terminal window: it can write, as the page cannot. */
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
    this.go()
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
      link = new Link(await stage.connect(), { connect: stage.connect, find: stage.find })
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
      link = new Link(await stage.connect(), { connect: stage.connect, find: stage.find })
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
