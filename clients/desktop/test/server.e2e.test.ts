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
import { PROTOCOL } from "../src/protocol"
import { App } from "../src/state/app"
import { agentOutcome, callState, launched, pendingCalls } from "../src/state/calls"
import { MODEL_FLOAT, pickModel } from "../src/state/models"
import type { Target } from "../src/state/session"
import { taskList } from "../src/state/tasks"
import { type Drawn, draw } from "../src/view/node"
import type { Item, Transcript } from "../src/view/transcript"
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

  /** Connects to a server that runs, never starting one. */
  readonly find = () => Client.connect(socketTransport(this.home))

  /** Connects, starting the server when none listens, as the Rust core does. */
  readonly connect = async (): Promise<Client> => {
    const deadline = Date.now() + 10_000
    let started = false
    for (;;) {
      try {
        return await this.find()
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
    const link = new Link(await this.connect(), { connect: this.connect, find: this.find })
    this.links.push(link)
    const app = new App(link)
    await app.list()
    return app
  }

  /** Another client, such as the terminal window: it can write, as the page cannot. */
  async other(): Promise<Client> {
    const client = await this.connect()
    this.clients.push(client)
    return client
  }

  /** In `cwd` fake-claude replays `fixture`; it stops after line `pause` until `go`. */
  plays(fixture: string, pause?: number) {
    copyFileSync(join(FIXTURES, fixture), join(this.cwd, "fake-claude.jsonl"))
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
  expect(list(app)!.ids).toEqual(expect.arrayContaining(["default", "opus", "sonnet"]))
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
