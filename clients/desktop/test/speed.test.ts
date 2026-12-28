// What a long thread costs: each size is compared with four times the size,
// so that a slow machine passes and work that goes over the whole chat for
// every event does not. The page itself is measured by scripts/speed.ts.
// The head of a subagent's page is tested here too.

import { describe, expect, setDefaultTimeout, test } from "bun:test"

import { long } from "../dev/scenes"
import { sdkLink } from "../dev/sdk"
import type { EventMessage } from "../src/connection/client"
import type { Agent, Event } from "../src/protocol"
import { App } from "../src/state/app"
import { eachFrame } from "../src/state/pace"
import type { Target } from "../src/state/session"
import { Heights } from "../src/ui/heights"
import { Markdown } from "../src/view/markdown"
import { Transcript } from "../src/view/transcript"
import { drawn } from "./drawn"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

const { Brief, agentCounts } = await import("../src/ui/agent")

// What is slow is said by `grows`, not by a machine that is busy.
setDefaultTimeout(30_000)

/** Rounds in all, before it is said that something is too slow. */
const ROUNDS = 40

/**
 * `large`, `small` at four times the size, may take `most` times as long;
 * below `floor` ms nothing is said. The two take turns, and of each the
 * least of `rounds` counts, as what else the machine does only adds to it.
 * On a busy one that may be too few: then it goes on before it fails.
 */
function grows(what: string, small: () => void, large: () => void, most: number, floor = 2, rounds = 5) {
  // On a busy machine the clock counts how long a run waited, and on an idle one the processor's time counts the threads beside it: the less of the two.
  const time = (run: () => void) => {
    const [from, used] = [performance.now(), process.cpuUsage()]
    run()
    const { user, system } = process.cpuUsage(used)
    return Math.min(performance.now() - from, (user + system) / 1000)
  }
  let [one, four] = [Number.POSITIVE_INFINITY, Number.POSITIVE_INFINITY]
  const slow = () => four > Math.max(floor, one) * most
  for (let i = 0; i < rounds || (slow() && i < ROUNDS); i++) {
    one = Math.min(one, time(small))
    four = Math.min(four, time(large))
  }
  if (process.env.H7_TIMES) console.log(`${what}: ${one.toFixed(2)} ms, at four times the size ${four.toFixed(2)} ms`)
  if (slow()) throw new Error(`${what}: ${one} ms, then ${four} ms`)
}

const played = (events: readonly Event[]) => {
  const transcript = new Transcript()
  for (const event of events) transcript.apply(event)
  return transcript
}

/** Frames a test lets come by hand. */
function byHand() {
  const waiting: (() => void)[] = []
  const pace = eachFrame((run) => void waiting.push(run), () => {})
  return { pace, frame: () => waiting.splice(0).forEach((run) => run()) }
}

describe("a long thread", () => {
  test("20,000 items open in about four times the time of 5000", () => {
    const [small, large] = [long(5000), long(20_000)]
    const open = (events: readonly Event[]) => () => new Heights().set(played(events).blocks())
    grows("open", open(small), open(large), 10)
  })

  test("one more event, with the list and the heights after it, does not go through every item's text again", () => {
    const at = (items: number) => {
      const transcript = played(long(items))
      const heights = new Heights()
      heights.set(transcript.blocks())
      return () => {
        for (let i = 0; i < 20; i++) {
          transcript.apply({ kind: "text", text: "said" })
          heights.set(transcript.blocks())
          heights.range(heights.total, 900, 900)
        }
      }
    }
    grows("20 events at the end", at(5000), at(20_000), 10, 10)
  })
})

describe("a reply of 1 MB in pieces of 20 characters", () => {
  const PIECE = 20
  const part = "Some **bold** text with `code` in it.\n\n- one\n- two\n\n```ts\nconst a = 1\n```\n\n"
  const reply = part.repeat(Math.ceil(1_000_000 / part.length))

  test("a piece costs the same however long the reply is", () => {
    const at = (size: number) => () => {
      const transcript = new Transcript(undefined, byHand().pace)
      for (let from = 0; from < size; from += PIECE) transcript.apply({ kind: "text_delta", text: reply.slice(from, from + PIECE) })
    }
    grows("pieces", at(250_000), at(1_000_000), 10, 5, 3)
  })

  test("it is drawn once a frame, whole, and at the end at once", () => {
    const { pace, frame } = byHand()
    const transcript = new Transcript(undefined, pace)
    transcript.apply({ kind: "text_delta", text: "a" })
    const item = transcript.items[0]!
    const drawnTexts: string[] = []
    item.watch.on(() => drawnTexts.push(item.kind === "assistant" ? item.text : ""))
    for (let i = 0; i < 100; i++) transcript.apply({ kind: "text_delta", text: "b" })
    expect(drawnTexts).toEqual([])
    frame()
    expect(drawnTexts).toEqual([`a${"b".repeat(100)}`])
    transcript.apply({ kind: "text_delta", text: "c" })
    transcript.apply({ kind: "text", text: "all" })
    expect(drawnTexts.slice(1)).toEqual(["all"])
    // The frame asked for before that has nothing left to say.
    frame()
    expect(drawnTexts).toHaveLength(2)
  })

  test("a command's output is drawn once a frame too", () => {
    const { pace, frame } = byHand()
    const transcript = new Transcript(undefined, pace)
    transcript.apply({ kind: "tool_call", id: "a", name: "Bash", input: { command: "ls" } })
    let told = 0
    transcript.items[0]!.watch.on(() => told++)
    for (let i = 0; i < 100; i++) transcript.apply({ kind: "tool_output", id: "a", text: "b\n" })
    expect(told).toBe(0)
    frame()
    expect(told).toBe(1)
  })

  test("a frame's worth of it is read in a few ms at the end of 1 MB too", () => {
    const markdown = new Markdown()
    const frames: number[] = []
    let text = ""
    for (let from = 0; from < reply.length; from += PIECE * 20) {
      text += reply.slice(from, from + PIECE * 20)
      const began = performance.now()
      markdown.update(text, true)
      frames.push(performance.now() - began)
    }
    const middle = (times: number[]) => times.toSorted((a, b) => a - b)[times.length >> 1]!
    const [first, last] = [middle(frames.slice(0, 200)), middle(frames.slice(-200))]
    if (process.env.H7_TIMES) console.log(`a frame of Markdown: ${first.toFixed(3)} ms, at 1 MB ${last.toFixed(3)} ms`)
    // Far below what a whole reading takes: hundreds of ms.
    expect(last).toBeLessThan(10)
  })
})

test("what waits for a frame runs once, and without a frame a little later", () => {
  const waiting: (() => void)[] = []
  const late: (() => void)[] = []
  const pace = eachFrame((run) => void waiting.push(run), (run) => void late.push(run))
  const ran: string[] = []
  const a = () => void ran.push("a")
  pace(a)
  pace(a)
  pace(() => void ran.push("b"))
  expect([ran, waiting.length]).toEqual([[], 1])
  // A window out of sight gets no frame.
  late[0]!()
  expect(ran).toEqual(["a", "b"])
  waiting[0]!()
  expect(ran).toEqual(["a", "b"])
  // One asked for by what runs is in the next frame.
  pace(() => pace(a))
  waiting[1]!()
  expect([ran.length, waiting.length]).toEqual([2, 3])
})

const agent = (n: number, more: Partial<Agent> = {}): Agent => ({ id: `task${n}`, n, name: `part ${n}`, kind: "general-purpose", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [], ...more })

/** A window on H7 0.6 with the threads of `mock` (dev/sdk.ts), opened by their ids there. */
async function windowOn(mock: MockServer) {
  const { link, ids } = await sdkLink(mock)
  const app = new App(link, noNative)
  await app.enter()
  await waitFor(() => app.sessions.length === ids.size, "the threads")
  const open = async (id: string) => {
    const { cwd } = mock.record(id)
    await app.session.open({ session_id: ids.get(id)!, cwd, title: id } as Target)
  }
  const play = (event: Event) => app.session.event({ type: "event", session_id: app.session.info!.session_id, seq: 0, event } as EventMessage)
  return { app, open, play }
}

test("200 subagents that all change in one frame are drawn once, in their order, as they are now", async () => {
  const mock = new MockServer()
  const id = mock.thread({ chat_id: "c" }, [{ kind: "user", text: "go" }, ...Array.from({ length: 200 }, (_, i): Event => ({ kind: "agent", agent: agent(i + 1) }))])
  const { app, open, play } = await windowOn(mock)
  await open(id)
  const { pace, frame } = byHand()
  app.session.pace = pace
  let told = 0
  app.session.watch.on(() => told++)
  for (let round = 1; round <= 3; round++) for (let n = 200; n > 0; n--) play({ kind: "agent", agent: agent(n, { tools: round }) })
  expect(told).toBe(0)
  frame()
  expect(told).toBe(1)
  expect(app.session.agents.map((a) => a.n)).toEqual(Array.from({ length: 200 }, (_, i) => i + 1))
  expect(app.session.agents.every((a) => a.tools === 3)).toBe(true)
  for (let n = 0; n < 50; n++) play({ kind: "usage", output_tokens: n } as Event)
  expect(told).toBe(1)
  frame()
  expect(told).toBe(2)
  // What the user waits for does not wait.
  play({ kind: "approval_needed", request_id: "r", tool: "Bash", input: {} })
  expect(told).toBe(3)
  app.link.close()
})

test("after 200 switches the threads left are not kept", async () => {
  const mock = new MockServer()
  const ids = Array.from({ length: 4 }, (_, i) => mock.thread({ session_id: `t${i}`, chat_id: `c${i}` }, [{ kind: "user", text: "go" }, { kind: "agent", agent: agent(1) }, ...long(50)]))
  const { app, open, play } = await windowOn(mock)
  const pages: WeakRef<object>[] = []
  for (let i = 0; i < 200; i++) {
    await open(ids[i % 4]!)
    play({ kind: "agent_event", agent_id: "task1", index: 0, event: { kind: "text", text: "a" } })
    app.session.view("task1")
    pages.push(new WeakRef(app.session.page!.transcript), new WeakRef(app.session.agentPage("task1")!.transcript))
  }
  let left = pages.length
  // What is held in the last task goes a moment later.
  for (let i = 0; i < 20 && left > 20; i++) {
    await Bun.sleep(5)
    Bun.gc(true)
    left = pages.filter((page) => page.deref()).length
  }
  if (process.env.H7_TIMES) console.log(`transcripts held after 200 switches: ${left} of ${pages.length}`)
  expect(left).toBeLessThanOrEqual(20)
  app.link.close()
})

describe("the head of a subagent's page", () => {
  test("its counts leave out what there is none of", () => {
    expect(agentCounts(agent(1))).toBe("")
    expect(agentCounts(agent(1, { tools: 1, tokens: 90 }))).toBe("1 tool · 90 tokens")
    const todos = [{ content: "a", status: "completed" }, { content: "b", status: "pending" }]
    expect(agentCounts(agent(1, { tools: 14, tokens: 8200, todos }))).toBe("14 tools · 8.2k tokens · 1/2 todos")
    expect(agentCounts(agent(1, { todos: [todos[0]!] }))).toBe("all done")
  })

  test("it says the task, the todos, and the result only once it ended", async () => {
    const mock = new MockServer()
    const todos = [{ content: "look", status: "completed" }, { content: "fix it", status: "in_progress", active_form: "Fixing <it>" }]
    const id = mock.thread({ chat_id: "c" }, [
      { kind: "user", text: "go" },
      { kind: "tool_call", id: "task1", name: "Task", input: { prompt: "Find the cause." } },
      { kind: "agent", agent: agent(1, { todos, result: "early" }) },
    ])
    const { app, open, play } = await windowOn(mock)
    await open(id)
    const html = () => drawn(() => Brief({ app, id: "task1" })).replace(/<!--.*?-->/g, "")
    expect(html()).toContain("Find the cause.")
    expect(html()).toContain("1/2 todos")
    expect(html()).toContain("Fixing &lt;it>")
    expect(html()).toContain('aria-label="in progress"')
    expect(html()).not.toContain("early")
    play({ kind: "agent", agent: agent(1, { todos, state: "failed", ended_at: 5, result: "It could not." }) })
    expect(html()).toContain("Failed")
    expect(html()).toContain("It could not.")
    app.link.close()
  })
})
