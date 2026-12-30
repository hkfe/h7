// The thread's subagents on the 0.6 link (src/connection/sdk/live_agents.ts),
// over the SDK's FakeGateway: the tree and the logs as h7-server 0.6 writes
// them, also where the tree is not so.

import { create, type DescMessage, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import { realClock } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"
import { afterEach, expect, test } from "bun:test"

import { MOST_LOGS } from "../src/connection/sdk/agent_logs"
import { SdkServer } from "../src/connection/sdk/server"
import type { Agent, Event } from "../src/protocol"
import { App } from "../src/state/app"
import { swarmOf } from "../src/state/swarm"
import { timelineOf } from "../src/state/timeline"
import { waitFor } from "./helpers"
import { noNative } from "./mock"
import { decoders, fakeClient, fakePorts, NODE, say } from "./sdk_fakes"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const T = `${NODE}/thread/1`
const { AgentStatus } = th

async function world() {
  /** The server's clock, a second further with each start and end. */
  let now = 1_000_000
  // The fake dates a log's entries as it sends them, one after the other: here each has the time it was written at.
  let sent: bigint[] = []
  const gw = await FakeGateway.create(NODE, { ...realClock, now: () => Number(sent.shift() ?? now) })
  const times = new Map<string, bigint[]>()
  const inside = gw as unknown as { sendLog(stream: { thread: string }, entries: { seq: bigint }[]): void }
  const sendLog = inside.sendLog.bind(gw)
  inside.sendLog = (stream, entries) => {
    sent = entries.map(({ seq }) => times.get(stream.thread)![Number(seq) - 1]!)
    sendLog(stream, entries)
    sent = []
  }
  const log = <D extends DescMessage>(at: string, kind: string, schema: D, body: MessageInitShape<D>) => {
    times.set(at, [...(times.get(at) ?? []), BigInt(now)])
    gw.append(at, `thread.${kind}`, toBinary(schema, create(schema, body)))
  }
  const text = (at: string, event: Event) => {
    times.set(at, [...(times.get(at) ?? []), BigInt(now)])
    say(gw, event, at)
  }
  const set = (at: string, prop: string, value: unknown) => gw.set(at, at.includes("/workflow/") && !at.includes("/agent/") ? "Workflow" : "Agent", prop, value as never, T)
  const parent = (at: string) => at.split("/").slice(0, -2).join("/")
  const tick = () => (now += 1000)
  gw.set(T, "Thread", "title", "one", T)
  gw.set(T, "Thread", "status", "running", T)
  return {
    gw, set, text, tick, log,
    now: () => now,
    /** As the server starts one: its thread's own first entry takes its name away and sets it idle. */
    start: (at: string, name: string) => {
      tick()
      for (const one of [parent(at), at]) log(one, "agent_started", th.AgentStartedEventSchema, { child: at, parent: parent(at), description: name })
      set(at, "name", name)
      set(at, "status", "running")
      if (!at.includes("/workflow/") || at.includes("/agent/")) set(at, "started_ms", BigInt(now))
      set(at, "name", "")
      set(at, "status", "idle")
    },
    /** With `used`, the server sets one that ended to `running` again. */
    end: (at: string, status = AgentStatus.COMPLETED, result = "", used = false) => {
      tick()
      for (const one of [at, parent(at)]) log(one, "agent_ended", th.AgentEndedEventSchema, { child: at, status, result })
      set(at, "status", status === AgentStatus.COMPLETED ? "done" : status === AgentStatus.FAILED ? "failed" : "stopped")
      if (!used) return
      for (const one of [parent(at), at]) log(one, "agent_reopened", th.AgentReopenedEventSchema, { child: at })
      log(at, "agent_usage", th.AgentUsageEventSchema, { agentId: at.split("/").at(-1)!, totalTokens: 900n })
      set(at, "status", "running")
      set(at, "tokens", 900n)
    },
    open: async () => {
      const server = new SdkServer(await fakeClient(gw), fakePorts([], gw), decoders)
      closers.push(() => server.close())
      const app = new App(server, noNative)
      await app.enter()
      await app.session.open({ session_id: T, cwd: "/work", title: "" })
      await waitFor(() => app.session.info?.session_id === T, "the thread shown")
      return { app, server, of: (id: string) => app.session.agents.find((agent) => agent.id === id) as Agent }
    },
  }
}

const [a, b, c] = [`${T}/agent/a`, `${T}/agent/b`, `${T}/agent/a/agent/c`]
const said = (app: App, id: string) => app.session.agentPage(id)!.transcript.items.map((item) => ("text" in item ? item.text : item.kind))

test("subagents come up as they start, one under the other, and end with their time and result", async () => {
  const w = await world()
  const { app, of } = await w.open()
  w.start(a, "lead")
  const began = w.now()
  await waitFor(() => of("a")?.name === "lead", "the first")
  expect(of("a")).toMatchObject({ state: "running", started_at: began, tools: 0, tokens: 0 })
  w.set(a, "tools", 1n)
  w.set(a, "action", "Run ls")
  await waitFor(() => of("a").tools === 1 && of("a").action === "Run ls", "what it does")
  w.start(c, "look")
  await waitFor(() => of("c")?.name === "look", "the one under it")
  expect([of("c").parent, of("c").n > of("a").n]).toEqual(["a", true])
  expect(swarmOf(app.session.agents).rows.flatMap((row) => (row.kind === "agent" ? [`${row.depth} ${row.agent.name}`] : []))).toEqual(["0 lead", "1 look"])
  w.set(c, "status", "waiting")
  await waitFor(() => of("c").state === "waiting", "it waits")
  w.set(c, "status", "running")
  await waitFor(() => of("c").state === "running", "it goes on")
  w.end(c, AgentStatus.FAILED, "no runner")
  await waitFor(() => of("c").state === "failed" && of("c").ended_at !== undefined, "its end")
  expect(of("c")).toMatchObject({ ended_at: w.now(), result: "no runner" })
  w.end(a, AgentStatus.INTERRUPTED, "half of it")
  await waitFor(() => of("a").ended_at !== undefined, "the first one's end")
  expect(of("a")).toMatchObject({ state: "failed", result: "stopped" })
  expect(of("a").action).toBeUndefined()
})

test("one that ended does not run again because the server writes down what it used; one that goes on does", async () => {
  const w = await world()
  const { app, of } = await w.open()
  w.start(a, "lead")
  w.end(a, AgentStatus.COMPLETED, "fine", true)
  const ended = w.now()
  await waitFor(() => of("a")?.tokens === 900, "what it used")
  expect(of("a")).toMatchObject({ state: "done", ended_at: ended, result: "fine" })
  expect(timelineOf(app.session.agents, { now: ended + 60_000 }).rows[0]!.bar).toMatchObject({ running: false, to: ended })
  // Its page is open, so its own log says that it works.
  app.session.view("a")
  await waitFor(() => app.session.agentProblem("a") === undefined && app.session.agentPage("a") !== undefined, "its page")
  w.tick()
  w.log(a, "text", th.TextEventSchema, { text: "more" })
  await waitFor(() => of("a").state === "running", "it goes on")
  expect(of("a").ended_at).toBeUndefined()
  w.end(a, AgentStatus.COMPLETED, "finer")
  await waitFor(() => of("a").ended_at === w.now(), "its second end")
  expect(of("a").result).toBe("finer")
  // A reopening of its own, with something of the main agent's between.
  w.text(T, { kind: "text", text: "go on" } as Event)
  w.tick()
  w.log(T, "agent_reopened", th.AgentReopenedEventSchema, { child: a })
  w.set(a, "status", "running")
  await waitFor(() => of("a").state === "running", "sent on by the main agent")
})

test("a thread opened later has them as they stand, those that ended before the user's last message in the past", async () => {
  const w = await world()
  w.start(a, "lead")
  w.start(c, "look")
  w.end(c, AgentStatus.FAILED, "no runner", true)
  w.end(a, AgentStatus.COMPLETED, "fine", true)
  w.tick()
  w.text(T, { kind: "user", text: "again" } as Event)
  w.start(b, "notes")
  const { app, of } = await w.open()
  expect(app.session.agents.map(({ name, state, parent }) => [name, state, parent])).toEqual([
    ["lead", "done", undefined],
    ["look", "failed", "a"],
    ["notes", "running", undefined],
  ])
  expect([...app.session.past].sort()).toEqual(["a", "c"])
  expect([of("b").ended_at, of("c").result]).toEqual([undefined, "no runner"])
  expect(of("a").ended_at! - of("c").ended_at!).toBe(1000)
})

test("a subagent's page has its own log and what comes to it, and closes when it ends", async () => {
  const w = await world()
  w.start(a, "lead")
  w.text(a, { kind: "text", text: "first" } as Event)
  const { app, of } = await w.open()
  app.session.view("a")
  await waitFor(() => said(app, "a").length === 1, "what it said")
  w.text(a, { kind: "text", text: "second" } as Event)
  w.text(a, { kind: "tool_call", id: "x", name: "Bash", input: {} } as Event)
  await waitFor(() => said(app, "a").length === 3, "what it says")
  expect(said(app, "a")).toEqual(["first", "second", "tool"])
  const page = () => app.session.agentPage("a")!.transcript
  expect(page().running()).toHaveLength(1)
  w.end(a)
  await waitFor(() => of("a").state === "done", "its end")
  await waitFor(() => page().running().length === 0, "nothing runs in it")
  app.session.view(undefined)
  expect(app.session.viewing).toBeUndefined()
})

test("after the connection dropped they are right again, and the page that shows goes on", async () => {
  const w = await world()
  w.start(a, "lead")
  w.start(b, "notes")
  const { app, server, of } = await w.open()
  app.session.view("a")
  w.text(a, { kind: "text", text: "first" } as Event)
  await waitFor(() => said(app, "a").length === 1, "what it said")
  let back = false
  server.onBack(() => (back = true))
  await w.gw.peer.drop()
  w.end(b, AgentStatus.COMPLETED, "written")
  w.text(a, { kind: "text", text: "meanwhile" } as Event)
  await waitFor(() => back, "the connection back")
  await waitFor(() => of("b")?.state === "done" && of("b").ended_at !== undefined, "the end that was missed")
  await waitFor(() => said(app, "a").length === 2, "what was said meanwhile")
  w.text(a, { kind: "text", text: "last" } as Event)
  await waitFor(() => said(app, "a").length === 3, "what is said now")
  expect([app.session.viewing, said(app, "a")]).toEqual(["a", ["first", "meanwhile", "last"]])
})

test("a workflow and the agents in it are listed, and one H7 started waits, works and ends by its thread's log", async () => {
  const w = await world()
  const flow = `${T}/workflow/w`
  const inside = `${flow}/agent/i`
  const own = `${T}/agent/7`
  const { of } = await w.open()
  w.start(flow, "ship it")
  w.set(flow, "phase", "test")
  w.start(inside, "tests")
  await waitFor(() => of("i")?.name === "tests", "the agent in it")
  expect([of("w"), of("i")]).toMatchObject([{ kind: "workflow", name: "ship it", action: "test" }, { parent: "w" }])
  const spawned = (queued: boolean) => w.log(T, "child_spawned", th.ChildSpawnedEventSchema, { child: own, kind: "agent", title: "helper", queued })
  spawned(true)
  w.set(own, "name", "helper")
  w.set(own, "status", "queued")
  await waitFor(() => of("7") !== undefined, "the one that waits")
  expect(of("7")).toMatchObject({ state: "running", started_at: 0, action: "Waits for a free place" })
  w.tick()
  spawned(false)
  w.set(own, "status", "running")
  await waitFor(() => of("7").started_at === w.now(), "its start")
  w.tick()
  w.log(T, "child_done", th.ChildDoneEventSchema, { child: own, status: "done" })
  w.set(own, "status", "done")
  await waitFor(() => of("7").ended_at === w.now(), "its end")
  expect(of("7").state).toBe("done")
})

test("a log that cannot be read leaves what the tree says, and the page says why", async () => {
  const w = await world()
  w.start(a, "lead")
  w.gw.refuseLogs.set(a, "h7/no")
  w.set(c, "name", "look")
  w.set(c, "status", "done")
  const { app, of } = await w.open()
  // Its end is not known: none is made up.
  expect(of("c")).toMatchObject({ name: "look", state: "done", parent: "a" })
  expect(of("c").ended_at).toBeUndefined()
  app.session.view("a")
  await waitFor(() => app.session.agentProblem("a") !== undefined, "why its page is empty")
})

test("of a large swarm no more logs are followed than the gateway has room for, and the ends all come", async () => {
  const w = await world()
  const count = MOST_LOGS * 2
  const lead = (i: number) => `${T}/agent/l${i}`
  const under = (i: number) => `${lead(i)}/agent/u${i}`
  for (let i = 0; i < count; i++) {
    w.start(lead(i), `lead ${i}`)
    w.start(under(i), `under ${i}`)
  }
  const { app } = await w.open()
  const streams = () => [...(w.gw as unknown as { streams: Map<string, { kind: string }> }).streams.values()].filter(({ kind }) => kind === "log").length
  await waitFor(() => app.session.agents.length === count * 2, "all of them")
  expect(app.session.agents.every(({ name }) => /^(lead|under) \d+$/.test(name))).toBe(true)
  for (let i = 0; i < count; i++) w.end(under(i))
  await waitFor(() => app.session.agents.filter(({ ended_at }) => ended_at !== undefined).length === count, "every end")
  // The thread's own, and theirs.
  await waitFor(() => streams() <= MOST_LOGS + 1, "no more than there is room for")
})

test("those that ran in a coding agent that stopped, or in an interrupted turn, do not run on, and no end is made up", async () => {
  const w = await world()
  const { of } = await w.open()
  const turn = (status: number) => w.log(T, "turn_ended", th.TurnEndedEventSchema, { status })
  w.start(a, "lead")
  w.start(c, "look")
  w.start(b, "notes")
  await waitFor(() => of("b")?.name === "notes" && of("c")?.name === "look", "all three")
  w.tick()
  turn(th.TurnStatus.COMPLETED)
  w.text(T, { kind: "text", text: "done" } as Event)
  await Bun.sleep(30)
  expect(of("a").state).toBe("running")
  w.tick()
  turn(th.TurnStatus.INTERRUPTED)
  await waitFor(() => of("a").state === "failed", "the turn's end")
  for (const id of ["a", "b", "c"]) expect(of(id)).toMatchObject({ state: "failed", result: "stopped" })
  expect(of("a").ended_at).toBeUndefined()
  // The next turn sends one on; then the coding agent goes, as when H7 starts again.
  w.tick()
  w.log(T, "agent_reopened", th.AgentReopenedEventSchema, { child: b })
  await waitFor(() => of("b").state === "running", "it goes on")
  expect(of("a").state).toBe("failed")
  w.tick()
  w.log(T, "tier", th.TierEventSchema, { tier: "warm", reason: "restart" })
  await waitFor(() => of("b").state === "failed", "the coding agent's stop")
})
