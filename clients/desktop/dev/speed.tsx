// The page `scripts/speed.ts` measures: the window on the mock server, with
// threads as long as they get, and what the script asks it to do. Events go
// straight to the state, so the mock's own work is not in the numbers.

import { render } from "solid-js/web"

import { Client, type EventMessage } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { Event } from "../src/protocol"
import { App } from "../src/state/app"
import { Start } from "../src/state/start"
import "../src/ui/style.css"
import { transcriptReach } from "../src/ui/reach"
import { Window } from "../src/ui/window"
import { MockServer } from "../test/mock"
import { fill, long } from "./scenes"

/** How many subagents the thread with many has. */
const AGENTS = 200

const mock = new MockServer()
fill(mock)
for (const items of [5000, 20_000]) mock.thread({ session_id: `long${items}`, chat_id: `chat-long${items}`, cwd: "/w", model: "opus" }, long(items))

const agent = (n: number, tools: number): Event => ({
  kind: "agent",
  agent: { id: `task${n}`, n, name: `part ${n}`, kind: "general-purpose", state: "running", started_at: Date.now(), tools, tokens: tools * 100, action: `Read file ${tools}`, todos: [] },
})
mock.thread({ session_id: "agents200", chat_id: "chat-agents200", cwd: "/w", model: "opus" }, [
  { kind: "user", text: "Split it up." },
  ...Array.from({ length: AGENTS }, (_, i): Event[] => [{ kind: "tool_call", id: `task${i + 1}`, name: "Task", input: { description: `part ${i + 1}`, prompt: "Do it." } }, agent(i + 1, 0)]).flat(),
])

const connect = () => Client.connect(mock.open)
const start = new Start(async () => new Link(await connect(), { connect }), (link) => new App(link, { openLink: async () => {} }))
render(() => <Window start={start} />, document.getElementById("root")!)
await start.begin()
const app = start.app!
const { session } = app

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms))
const paint = () => new Promise<number>((resolve) => requestAnimationFrame(resolve))
/** After the frame that comes: its layout and paint are over. */
const painted = async () => {
  await paint()
  await sleep(0)
}
/** WebKit's clock has whole milliseconds, so a middle one would say 0 or 1. */
const mean = (times: number[]) => times.reduce((sum, ms) => sum + ms, 0) / Math.max(1, times.length)
const play = (...events: Event[]) => {
  for (const event of events) session.event({ type: "event", session_id: session.info!.session_id, seq: 0, event } as EventMessage)
}
const scroller = () => document.querySelector<HTMLElement>(".transcript")!

/** Main-thread milliseconds `step` costs: itself, and the frame after it with its layout. */
async function cost(step: () => void): Promise<{ step: number; frame: number }> {
  await painted()
  const from = performance.now()
  // Registered first, so it runs before the frame's other work.
  let began = 0
  requestAnimationFrame(() => (began = performance.now()))
  step()
  const stepped = performance.now()
  await painted()
  return { step: stepped - from, frame: performance.now() - began }
}

async function costs(times: number, step: (i: number) => void) {
  const all: { step: number; frame: number }[] = []
  for (let i = 0; i < times; i++) all.push(await cost(() => step(i)))
  return { step: mean(all.map((c) => c.step)), frame: mean(all.map((c) => c.frame)), worst: Math.max(...all.map((c) => c.step + c.frame)) }
}

const target = (id: string) => ({ session_id: id, chat_id: `chat-${id}`, cwd: mock.record(id).cwd, title: id })

const speed = {
  /** From the whole reply to the thread on the screen. */
  async open(id: string) {
    // From another thread, or nothing is opened.
    await session.open(target("question"))
    const inside = session as unknown as { show: (...args: unknown[]) => void }
    const show = Object.getPrototypeOf(session).show as (...args: unknown[]) => void
    let from = 0
    let built = 0
    inside.show = function (...args) {
      from = performance.now()
      show.apply(session, args)
      built = performance.now()
    }
    await session.open(target(id))
    await painted()
    delete (session as unknown as { show?: unknown }).show
    return { built: built - from, all: performance.now() - from, drawn: document.querySelectorAll(".block-place").length }
  },
  /** A tool, its result and an answer, one after the other at the end. */
  async events(times = 40) {
    return costs(times, (i) => {
      const id = `s${performance.now()}`
      const kinds: Event[][] = [[{ kind: "user", text: `again ${i}` }], [{ kind: "tool_call", id, name: "Bash", input: { command: "ls" } }, { kind: "tool_result", id, output: "a", is_error: false }], [{ kind: "text", text: "Said." }]]
      play(...kinds[i % 3]!)
    })
  },
  /** Pages up from the end. */
  async scroll(times = 40) {
    transcriptReach()!.scroll("end")
    return costs(times, () => transcriptReach()!.scroll("page-up"))
  },
  /** `size` characters in pieces of `piece`, `each` of them a frame; the cost of the first and the last tenth. */
  async stream(size: number, piece = 20, each = 20, kind = "answer") {
    play({ kind: "user", text: "Write." }, { kind: "status", model: "opus", mode: "default", busy: true })
    const part = kind === "code" ? "const value = call(1, 'two') // three\n" : kind === "prose" ? "Words with *emphasis* and `code` in them, and more. " : "## Part\n\nSome **bold** text with `code` in it, and a line that is long enough to be a sentence.\n\n- one\n- two\n\n```ts\nconst a = 1\n```\n\n"
    const text = (kind === "code" ? "```ts\n" : "") + part.repeat(Math.ceil(size / part.length))
    const all: number[] = []
    let last = 0
    for (let at = 0; at < size; ) {
      const c = await cost(() => {
        for (let k = 0; k < each && at < size; k++, at += piece) play({ kind: "text_delta", text: text.slice(at, at + piece) })
      })
      all.push(c.step + c.frame)
      const { scrollHeight, clientHeight, scrollTop } = scroller()
      last = Math.max(last, scrollHeight - clientHeight - scrollTop)
    }
    const tenth = Math.ceil(all.length / 10)
    const tenths = { first: mean(all.slice(0, tenth)), last: mean(all.slice(-tenth)), worst: Math.max(...all), total: all.reduce((a, b) => a + b, 0), offEnd: last }
    const closing = await cost(() => play({ kind: "text", text: text.slice(0, size) }, { kind: "status", model: "opus", mode: "default", busy: false }))
    return { ...tenths, closing: closing.step + closing.frame }
  },
  /** Subagents that say what they do: `each` of them a frame. */
  async agents(times = 40, each = AGENTS) {
    return costs(times, (i) => {
      for (let n = 1; n <= each; n++) play(agent(n, i + 1))
    })
  },
  async switches(times = 200) {
    const from = performance.now()
    for (let i = 0; i < times; i++) await session.open(target(["long5000", "tools", "agents", "live"][i % 4]!))
    await painted()
    return { each: (performance.now() - from) / times, elements: document.querySelectorAll("*").length }
  },
  async selectAll() {
    return cost(() => transcriptReach()!.selectAll())
  },
}
Object.assign(window, { mock, app, speed, painted, play, reach: transcriptReach })
document.title = "ready"
