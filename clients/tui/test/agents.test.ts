// Subagents: asking from the main chat (aneed-1) and switching in (aswitch-1).

import { afterEach, expect, test } from "bun:test"

import { frame, frameText, screen } from "../src/ui/screen"
import type { UiPiece } from "../src/protocol"
import { GUARD_MS, TOAST_MS } from "../src/state/app"
import { type World, demo, press, type, waitFor, world } from "./helpers"

let w: World | undefined
afterEach(async () => {
  await w?.close()
  w = undefined
})

const shown = (w: World, columns = 100, rows = 24) => frameText(screen(w.app, columns, rows))

/** Starts the demo's two agents and waits until agent 2 asks. */
async function agents(): Promise<World> {
  const w = await world()
  type(w.app, "split it into agents")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "agent 2's approval")
  // The card takes its keys once its guard ends.
  w.advance(GUARD_MS)
  return w
}

test("a subagent's approval shows in the main chat's box, labelled with the agent; answering it leaves a record", async () => {
  w = await agents()
  // A draft waits in the composer while you answer.
  w.app.composer.set("also bump tokio")
  let rows = shown(w)
  const top = rows.findIndex((r) => r.startsWith("╭"))
  expect(rows[top]).toMatch(/^╭─ Bash command ─+ from agent 2 · write users migration ──╮$/)
  expect(rows.slice(top + 1, top + 9).map((r) => r.slice(2, 80).trimEnd())).toEqual([
    "",
    "  psql $DEV_DB -f migrations/0042_users_email.sql",
    "  Apply the new migration to the dev database",
    "",
    "Do you want to proceed?",
    "❯ 1. Yes",
    "  2. Yes, and don't ask again for psql this session",
    "  3. No, and tell it what to do differently (esc)",
  ])
  expect(rows[top + 9]).toMatch(/^╰─ your draft is kept ─+ 1-3 or ↑↓ enter ──╯$/)
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  rows = shown(w, 120)
  expect(rows.find((r) => r.includes("approved"))).toMatch(
    /^ ◆ agent 2 · write users migration {3}approved psql \$DEV_DB -f migrations\/0042_users_email\.sql …+ 1 · by you$/,
  )
  // The draft is back.
  expect(rows.some((r) => r.startsWith("│ ❯ also bump tokio"))).toBe(true)
})

test("an agent's approval answered while reconnecting is not recorded, and the card stays", async () => {
  w = await agents()
  w.app.reconnecting = true
  press(w.app, { name: "char", char: "1" })
  expect(w.app.toastText()).toBe("Reconnecting to h7-server: answer once it is back")
  expect(w.app.transcript.items.some((i) => i.kind === "record")).toBe(false)
  expect(w.app.cards.length).toBe(1)
  expect(w.server.received.some((m) => m.type === "session.approve")).toBe(false)
})

test("two asks: `1 of 2` on the box and the next one under the options", async () => {
  w = await agents()
  w.app.cards.push({ kind: "approval", requestId: "x", tool: "Bash", input: { command: "cargo test" }, agentId: "a1" })
  const rows = shown(w, 100, 30)
  expect(rows.find((r) => r.startsWith("╭"))).toMatch(/^╭─ 1 of 2 · Bash command ─+/)
  expect(rows.some((r) => r.startsWith("│ ◆ next: agent 1 · fix flaky test asks to run cargo test"))).toBe(true)
})

test("switching into an agent: its transcript full-screen, read-only, an ember header and rail; [ ] step, esc goes back", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  w.app.openAgent("a1")
  const s = screen(w.app, 120, 16)
  const rows = frameText(s)
  expect(rows[0]).toMatch(/^ ← viewing agent 1\/2: fix flaky test · \S running \d+:\d\d · read-only +\[ \] prev\/next {3}esc to return$/)
  expect(rows.slice(1, 7)).toEqual([
    "│",
    "│▌ task from h7  ·  agent 1 of 2",
    "│▌ parser::tests::nested_arrays fails about 1 run in 20. Find the cause and fix it.",
    "│",
    expect.stringMatching(/^│● Read src\/lexer\.rs …+ 12 lines {2}▸$/),
    "│",
  ])
  expect(rows[12]).toMatch(/^┌─ read-only ─+┐$/)
  expect(rows[13]).toMatch(/^│ \S it is working; you are watching +\[ \] other agents · esc back to the main chat │$/)
  expect(rows[15]).toMatch(/^ {2}agent 1\/2 {3}main chat idle/)
  expect(s.cursor).toBeUndefined()
  const lines = frame(s)
  expect(lines[0]!.every((sp) => sp.style?.bg === "head_bg")).toBe(true)
  expect(lines[1]![0]!.style?.fg).toBe("agent_rail")
  expect(lines[2]!.find((sp) => sp.text === "task from h7")?.style).toEqual({ fg: "agent", bold: true, bg: "agent_band" })
  // ] goes to agent 2, which has finished; [ comes back; typing does nothing.
  press(w.app, { name: "char", char: "]" })
  await waitFor(() => shown(w!)[0]!.includes("agent 2/2"), "agent 2")
  expect(shown(w)[0]).toMatch(/write users migration · ✓ done 0:59 {2}/)
  expect(shown(w).some((r) => r.startsWith("│● Run psql"))).toBe(true)
  expect(shown(w).some((r) => r.includes("✓ it has finished"))).toBe(true)
  type(w.app, "x")
  expect(w.app.composer.isEmpty()).toBe(true)
  press(w.app, { name: "char", char: "[" })
  expect(w.app.viewing).toBe("a1")
  press(w.app, "escape")
  expect(w.app.viewing).toBeUndefined()
  expect(shown(w)[0]).toStartWith(" h7.dev")
})

test("an agent opened after its events went by is fetched with session.agent", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  // Reopen the chat: agent events are replayed, but the TUI asks for the agent's own.
  const chat = w.app.session!
  await w.app.open(chat.chat_id!, w.app.cwd)
  w.app.openAgent("a2")
  await waitFor(() => shown(w!).some((r) => r.startsWith("│● Run psql")), "agent 2's transcript")
})

// A slow fetch that came back after a switch added the old chat's agent to the new one.
test("an agent's transcript that comes after a switch is dropped", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  await w.app.open(w.app.session!.chat_id!, w.app.cwd)
  w.server.slow.set("session.agent", 200)
  w.app.openAgent("a2")
  await w.app.open()
  w.app.toast = undefined
  const fresh = w.app.session!.session_id
  await Bun.sleep(400)
  expect(w.app.session!.session_id).toBe(fresh)
  expect(w.app.agents.has("a2")).toBe(false)
  expect(w.app.toastText() ?? "").not.toContain("could not open the agent")
})

/** Agent 9 joins chat `id` with none of its events: opening it fetches them. */
function agentNine(w: World, id: string) {
  const agent = { id: "a9", n: 9, name: "late agent", kind: "general-purpose", state: "running" as const, started_at: 1000, tools: 0, tokens: 0, todos: [] }
  w.server.play(id, { kind: "agent", agent })
}

const texts = (w: World, id: string) => w.app.agentTranscript(id).items.flatMap((i) => (i.kind === "assistant" ? [i.text] : []))

/** Holds the window's next `session.agent` request; `answer` settles it with the server's reply, changed by `edit`. */
function holdAgentFetch(w: World) {
  const server = w.app.server
  const request = server.request.bind(server)
  let answer: ((edit: (reply: any) => any) => Promise<void>) | undefined
  server.request = ((r: { type: string }, attached?: unknown) => {
    if (r.type !== "session.agent" || answer) return request(r as never, attached as never)
    const reply = request(r as never, attached as never)
    return new Promise((resolve, reject) => {
      answer = async (edit) => {
        try {
          resolve(edit(await reply))
        } catch (error) {
          reject(error)
        }
      }
    })
  }) as typeof server.request
  return { answer: (edit: (reply: any) => any = (r) => r) => answer!(edit), asked: () => answer !== undefined }
}

test("live events that come while an agent's transcript is fetched are held, then shown after it, once", async () => {
  w = await agents()
  const id = w.app.session!.session_id
  agentNine(w, id)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  const fetch = holdAgentFetch(w)
  w.app.openAgent("a9")
  await waitFor(fetch.asked, "the fetch")
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 0, event: { kind: "text", text: "Held." } })
  // Events come in order: once this one is shown, the one above is held.
  w.server.play(id, { kind: "agent_event", agent_id: "a2", index: 100, event: { kind: "text", text: "Marker." } })
  await waitFor(() => texts(w!, "a2").includes("Marker."), "the held event")
  // Held until the reply is in.
  expect(texts(w, "a9")).toEqual([])
  await fetch.answer()
  await waitFor(() => texts(w!, "a9").includes("Held."), "the held event")
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 1, event: { kind: "text", text: "After." } })
  await waitFor(() => texts(w!, "a9").includes("After."), "the next event")
  expect(texts(w, "a9")).toEqual(["Held.", "After."])
})

// The fetch's reply put back the agent as it was when the reply was built,
// over an `agent` event that came while it was on its way.
test("an agent's record that comes live during its fetch is not overwritten by the reply", async () => {
  w = await agents()
  const id = w.app.session!.session_id
  agentNine(w, id)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  const fetch = holdAgentFetch(w)
  w.app.openAgent("a9")
  await waitFor(fetch.asked, "the fetch")
  const old = w.app.agents.get("a9")!
  w.server.play(id, { kind: "agent", agent: { ...old, state: "done", tools: 4 } })
  await waitFor(() => w!.app.agents.get("a9")?.tools === 4, "the live record")
  await fetch.answer((reply) => ({ ...reply, agent: old }))
  await Bun.sleep(20)
  expect(w.app.agents.get("a9")).toMatchObject({ state: "done", tools: 4 })
})

test("a fetched transcript that cannot be shown shows the error, keeps live events, and is fetched again next time", async () => {
  w = await agents()
  const id = w.app.session!.session_id
  agentNine(w, id)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  const fetch = holdAgentFetch(w)
  w.app.openAgent("a9")
  await waitFor(fetch.asked, "the fetch")
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 2, event: { kind: "text", text: "Live." } })
  w.server.play(id, { kind: "agent_event", agent_id: "a2", index: 100, event: { kind: "text", text: "Marker." } })
  await waitFor(() => texts(w!, "a2").includes("Marker."), "the held event")
  await fetch.answer((reply) => ({ ...reply, events: [null], next: 2 }))
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open the agent")), "the error")
  expect(texts(w, "a9")).toEqual(["Live."])
  const asked = w.server.received.length
  w.app.openAgent("a9")
  await waitFor(() => w!.server.received.slice(asked).some((m) => m.type === "session.agent"), "a second fetch")
})

// The agent's record went in even when the reply's transcript could not be
// built: a reply with no agent stored `undefined` and drawing threw.
test("a fetched reply that cannot be built leaves the agent's record, and the window still draws", async () => {
  w = await agents()
  const id = w.app.session!.session_id
  agentNine(w, id)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  const old = w.app.agents.get("a9")
  const fetch = holdAgentFetch(w)
  w.app.openAgent("a9")
  await waitFor(fetch.asked, "the fetch")
  await fetch.answer((reply) => ({ ...reply, agent: undefined, events: [null] }))
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open the agent")), "the error")
  expect(w.app.agents.get("a9")).toBe(old)
  expect(() => shown(w!)).not.toThrow()
})

// A -> B -> A reuses A's session id, so a late reply from the first visit
// passed the session check and put back an older transcript and agent.
test("an agent's transcript fetched before a switch away and back is dropped", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  agentNine(w, a)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  const first = holdAgentFetch(w)
  w.app.openAgent("a9")
  await waitFor(first.asked, "the first fetch")
  await w.app.open()
  await w.app.openSession(a)
  expect(w.app.session!.session_id).toBe(a)
  const again = w.server.received.length
  w.app.openAgent("a9")
  await waitFor(() => w!.server.received.slice(again).some((m) => m.type === "session.agent"), "the second fetch")
  w.server.play(a, { kind: "agent_event", agent_id: "a9", index: 0, event: { kind: "text", text: "Fresh." } })
  await waitFor(() => texts(w!, "a9").includes("Fresh."), "the live event")
  const agent = w.app.agents.get("a9")
  const transcript = w.app.agentTranscript("a9")
  // The first fetch's reply comes now, and changes nothing.
  await first.answer((reply) => ({ ...reply, agent: { ...reply.agent, state: "running" }, events: [], next: 0 }))
  await Bun.sleep(20)
  expect(w.app.agents.get("a9")).toBe(agent)
  expect(w.app.agentTranscript("a9")).toBe(transcript)
  expect(texts(w, "a9")).toEqual(["Fresh."])
})

// The held events were let go before they were replayed: a bad one lost
// the rest, no error showed, and the agent was never fetched again.
test("a held live event that cannot be shown shows the error, keeps the others, and the agent is fetched again", async () => {
  w = await agents()
  const id = w.app.session!.session_id
  agentNine(w, id)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  const fetch = holdAgentFetch(w)
  w.app.openAgent("a9")
  await waitFor(fetch.asked, "the fetch")
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 0, event: null as never })
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 1, event: { kind: "text", text: "Live." } })
  // Events come in order: once this one is shown, the two above are held.
  w.server.play(id, { kind: "agent_event", agent_id: "a2", index: 100, event: { kind: "text", text: "Marker." } })
  await waitFor(() => texts(w!, "a2").includes("Marker."), "the held events")
  await fetch.answer((reply) => ({ ...reply, events: [], next: 0 }))
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open the agent")), "the error")
  expect(texts(w, "a9")).toEqual(["Live."])
  const asked = w.server.received.length
  w.app.openAgent("a9")
  await waitFor(() => w!.server.received.slice(asked).some((m) => m.type === "session.agent"), "a second fetch")
})

// The replay of a bad held event threw before the reply's agent record
// went in: a script's screen viewing an agent the window did not know
// drew no transcript, and a known one kept its old state.
test("a held live event that cannot be shown still lets the fetched agent and transcript show", async () => {
  w = await agents()
  const id = w.app.session!.session_id
  agentNine(w, id)
  await waitFor(() => w!.app.agents.has("a9"), "agent 9")
  // The window has lost agent 9's record (a script names an agent it never saw).
  w.app.agents.delete("a9")
  const fetch = holdAgentFetch(w)
  w.server.ui({ kind: "screen", key: "watch", lines: [[{ text: " watching", style: {} }]], view: { agent_id: "a9" } }, id)
  await waitFor(fetch.asked, "the fetch")
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 1, event: null as never })
  w.server.play(id, { kind: "agent_event", agent_id: "a9", index: 2, event: { kind: "text", text: "Live." } })
  w.server.play(id, { kind: "agent_event", agent_id: "a2", index: 100, event: { kind: "text", text: "Marker." } })
  await waitFor(() => texts(w!, "a2").includes("Marker."), "the held events")
  await fetch.answer((reply) => ({ ...reply, agent: { ...reply.agent, state: "done" }, events: [{ kind: "text", text: "Fetched." }], next: 1 }))
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open the agent")), "the error")
  expect(w.app.agents.get("a9")).toMatchObject({ state: "done" })
  const rows = shown(w)
  expect(rows[0]).toContain("watching")
  expect(rows.some((r) => r.includes("Fetched."))).toBe(true)
  expect(rows.some((r) => r.includes("Live."))).toBe(true)
})

/** Holds the window's next `session.agent` request; `answer` settles it with `agent` and `events`, as later fetches of that agent are. */
function holdAgentLookup(w: World) {
  const server = w.app.server
  const request = server.request.bind(server)
  let answer: ((agent: unknown, events: unknown[]) => void) | undefined
  let refuse: (() => void) | undefined
  let answered: { agent: { id: string }; events: unknown[]; next: number } | undefined
  server.request = ((r: { type: string; agent_id?: string }, attached?: unknown) => {
    if (r.type === "session.agent" && answered && r.agent_id === answered.agent.id) return Promise.resolve(answered)
    if (r.type !== "session.agent" || answer) return request(r as never, attached as never)
    return new Promise((resolve, reject) => {
      answer = (agent, events) => {
        answered = { agent: agent as { id: string }, events, next: events.length }
        resolve(answered as never)
      }
      refuse = () => reject(new Error("no such agent"))
    })
  }) as typeof server.request
  return { answer: (agent: unknown, events: unknown[] = []) => answer!(agent, events), refuse: () => refuse!(), asked: () => answer !== undefined }
}

const agentSeven = { id: "a7", n: 7, name: "seventh agent", kind: "general-purpose", state: "running", started_at: 1000, tools: 0, tokens: 0, todos: [] }

// open_agent's lookup only checked the session id: after A -> B -> A its
// late reply put back an older agent and opened the view unasked.
test("open_agent's lookup of an agent, overtaken by a switch away and back, changes nothing", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  await w.app.open()
  const b = w.app.session!.session_id
  const lookup = holdAgentLookup(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
  await waitFor(lookup.asked, "the lookup")
  await w.app.openSession(b)
  await w.app.openSession(a)
  expect(w.app.session!.session_id).toBe(a)
  lookup.answer({ id: "a7", n: 7, name: "old agent", kind: "general-purpose", state: "running", started_at: 1000, tools: 0, tokens: 0, todos: [] })
  await Bun.sleep(20)
  expect(w.app.agents.has("a7")).toBe(false)
  expect(w.app.viewing).toBeUndefined()
})

// The lookup compared attaches: opening the shown thread again, or a switch
// that failed, dropped a good reply and the agent never opened.
test("open_agent's lookup still opens the agent after the same thread opens again or a switch fails", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  await w.app.open()
  const lookup = holdAgentLookup(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
  await waitFor(lookup.asked, "the lookup")
  await w.app.openSession(a)
  expect(String(await w.app.open("nope").catch((e) => e))).toContain("no chat nope")
  expect(w.app.session!.session_id).toBe(a)
  lookup.answer(agentSeven, [{ kind: "text", text: "Seventh at work." }])
  await waitFor(() => w!.app.viewing === "a7", "the agent")
  await waitFor(() => shown(w!).some((r) => r.includes("Seventh at work.")), "the agent's transcript")
  expect(w.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open"))).toBe(false)
  expect(w.app.toastText() ?? "").not.toContain("could not open")
})

// The lookup's reply opened its agent over one the user opened meanwhile.
test("open_agent's lookup leaves an agent the user opened while it was on its way", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  await w.app.open()
  const lookup = holdAgentLookup(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
  await waitFor(lookup.asked, "the lookup")
  expect(w.app.session!.session_id).toBe(a)
  w.app.openAgent("a1")
  expect(w.app.viewing).toBe("a1")
  lookup.answer(agentSeven)
  await Bun.sleep(20)
  expect(w.app.viewing).toBe("a1")
})

/** Holds each `session.agent` lookup by agent; `answer` settles one, and later fetches of that agent get the same reply. */
function holdAgentLookups(w: World) {
  const server = w.app.server
  const request = server.request.bind(server)
  const waiting = new Map<string, (reply: unknown) => void>()
  const answered = new Map<string, unknown>()
  server.request = ((r: { type: string; agent_id?: string }, attached?: unknown) => {
    if (r.type !== "session.agent") return request(r as never, attached as never)
    if (answered.has(r.agent_id!)) return Promise.resolve(answered.get(r.agent_id!))
    return new Promise((resolve) => waiting.set(r.agent_id!, resolve as (reply: unknown) => void))
  }) as typeof server.request
  return {
    asked: (id: string) => waiting.has(id),
    answer: (agent: { id: string }, events: unknown[] = []) => {
      const reply = { agent, events, next: events.length }
      answered.set(agent.id, reply)
      waiting.get(agent.id)!(reply)
    },
  }
}

const agentEight = { ...agentSeven, id: "a8", n: 8, name: "eighth agent" }

/** Holds back each `session.open` the window sends; `release` sends them, in order, and `refuse` fails them. */
function holdMoves(w: World) {
  const server = w.app.server
  const request = server.request.bind(server)
  const held: { send: () => void; refuse: () => void }[] = []
  let sent = 0
  server.request = ((r: { type: string }, attached?: unknown) => {
    if (r.type !== "session.open") return request(r as never, attached as never)
    sent++
    return new Promise((resolve, reject) =>
      held.push({ send: () => request(r as never, attached as never).then(resolve, reject), refuse: () => reject(new Error("no such session")) }),
    )
  }) as typeof server.request
  return {
    sent: () => sent,
    waiting: () => held.length,
    release: () => {
      for (const { send } of held.splice(0)) send()
    },
    refuse: () => {
      for (const { refuse } of held.splice(0)) refuse()
    },
    /** Sends the oldest held one (`ok`), or fails it. */
    next: (ok = true) => {
      const first = held.shift()!
      if (ok) first.send()
      else first.refuse()
    },
  }
}

/** The threads the window sends messages to. */
function watchSends(w: World): string[] {
  const server = w.app.server
  const request = server.request.bind(server)
  const sends: string[] = []
  server.request = ((r: { type: string; session_id?: string }, attached?: unknown) => {
    if (r.type === "session.send") sends.push(r.session_id!)
    return request(r as never, attached as never)
  }) as typeof server.request
  return sends
}

/** A second thread, written in so leaving it keeps it; the window is back on the first. */
async function keptThread(w: World): Promise<string> {
  const a = w.app.session!.session_id
  await w.app.open()
  const b = w.app.session!.session_id
  w.server.play(b, { kind: "user", text: "keep me" })
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "user"), "the message")
  await w.app.openSession(a)
  return b
}

/** `open_agent` moves waiting for the attaches before them. */
const agentsQueued = (w: World) => (w.app as unknown as { agentsQueued: number }).agentsQueued
/** Attaches waiting for the one on its way. */
const queued = (w: World) => (w.app as unknown as { queued: number }).queued

const failedToOpen = (w: World) => w.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open"))

// Both lookups saw no agent open: the first reply opened its agent, and the
// later action's reply was dropped, so the older action won. Each action
// also moved the window: the second move's reply has no transcript (the
// connection was there already), so the thread showed without its history
// or its approval card.
test("of two open_agent actions on their way, the later one wins whichever reply comes first, and the thread keeps its history", async () => {
  for (const order of [["a7", "a8"], ["a8", "a7"]]) {
    w = await agents()
    const a = w.app.session!.session_id
    const history = w.app.transcript.items.length
    const cards = w.app.cards.length
    await w.app.open()
    const lookups = holdAgentLookups(w)
    const moves = holdMoves(w)
    // Both actions come while the window is on its way to the thread.
    w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
    w.server.ui({ kind: "action", name: "open_agent", arg: "a8", session_id: a })
    await waitFor(() => moves.sent() > 0, "the move")
    await Bun.sleep(20)
    moves.release()
    await waitFor(() => lookups.asked("a8"), "the later lookup")
    await Bun.sleep(20)
    // The older action may give up before it asks.
    for (const id of order) if (lookups.asked(id)) lookups.answer(id === "a7" ? agentSeven : agentEight)
    await waitFor(() => w!.app.viewing === "a8", "the later agent")
    await Bun.sleep(20)
    expect({ order, viewing: w.app.viewing }).toEqual({ order, viewing: "a8" })
    expect(w.app.session!.session_id).toBe(a)
    expect(w.app.transcript.items.length).toBe(history)
    expect(w.app.cards.length).toBe(cards)
    expect(moves.sent()).toBe(1)
    await w.close()
    w = undefined
  }
})

// Picking a known agent of the shown thread while open_agent's move to
// another thread was on its way: the move's reply then showed the other
// thread, the newer pick was lost, and no agent opened. The other thread
// is kept (written in), so the move to it succeeds.
test("an agent picked on the shown thread while open_agent's move elsewhere is on its way wins", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const history = w.app.transcript.items.length
  const known = w.app.agentList()[0]!.id
  const b = await keptThread(w)
  const moves = holdMoves(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
  await waitFor(() => moves.waiting() === 1, "the move to the other thread")
  w.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a })
  moves.release()
  // The move lands, then the window comes back for the pick.
  await waitFor(() => moves.waiting() === 1, "the move back")
  expect(w.app.session!.session_id).toBe(b)
  moves.release()
  await waitFor(() => w!.app.session?.session_id === a && w!.app.viewing === known, "the picked agent")
  expect(w.app.transcript.items.length).toBe(history)
  expect(failedToOpen(w)).toBe(false)
})

// The pick with ] in an agent's view only marked the choice: the move's
// thread showed over it, with no agent open.
test("an agent picked with ] while open_agent's move elsewhere is on its way wins", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const [first, second] = w.app.agentList()
  const b = await keptThread(w)
  w.app.openAgent(first!.id)
  const moves = holdMoves(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
  await waitFor(() => moves.waiting() === 1, "the move to the other thread")
  press(w.app, { name: "char", char: "]" })
  expect(w.app.viewing).toBe(second!.id)
  const lookups = holdAgentLookups(w)
  moves.release()
  await waitFor(() => moves.waiting() === 1, "the move back")
  moves.release()
  await waitFor(() => w!.app.session?.session_id === a && w!.app.viewing === second!.id, "the picked agent")
  // The attach reply has no agent's own events (as on the server): the view fetches them.
  await waitFor(() => lookups.asked(second!.id), "the agent's transcript")
  expect(w.app.agentTranscript(second!.id).items).toEqual([])
  lookups.answer(second!, [{ kind: "text", text: "Second at work." }])
  await waitFor(() => shown(w!).some((r) => r.includes("Second at work.")), "the fetched transcript")
  expect(failedToOpen(w)).toBe(false)
})

// A second attach went to the shown thread while the move to the other
// one was on its way; when it failed, the window still showed the first
// thread while the connection was on the other, and its events were dropped.
test("a failed move back after open_agent's move leaves the window on the thread the connection is on", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const known = w.app.agentList()[0]!.id
  const b = await keptThread(w)
  const moves = holdMoves(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
  await waitFor(() => moves.waiting() === 1, "the move to the other thread")
  w.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a })
  moves.release()
  await waitFor(() => moves.waiting() === 1, "the move back")
  moves.refuse()
  await waitFor(() => failedToOpen(w!), "the error")
  expect(w.app.session!.session_id).toBe(b)
  // The other thread's events show: the window and the connection agree.
  w.server.play(b, { kind: "text", text: "Still here." })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant" && i.text.includes("Still here.")), "the other thread's event")
})

// An open_agent waiting for a move went back to its thread after a newer
// switch the user made meanwhile.
test("an open_agent waiting for a move gives way to a switch made meanwhile", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const known = w.app.agentList()[0]!.id
  const b = await keptThread(w)
  const moves = holdMoves(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
  await waitFor(() => moves.waiting() === 1, "the move to the other thread")
  w.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a })
  await waitFor(() => agentsQueued(w!) === 1, "the open_agent waiting")
  const opening = w.app.open()
  await waitFor(() => moves.waiting() === 2, "the new chat")
  moves.release()
  await opening
  await Bun.sleep(20)
  const fresh = w.app.session!.session_id
  expect([a, b]).not.toContain(fresh)
  expect(moves.sent()).toBe(2)
  expect(w.app.viewing).toBeUndefined()
})

// The move named the chat, not the session: open_agent with the session
// sent a second attach, whose reply had no transcript, and the thread
// showed without its history or its approval card.
test("open_agent for the thread a chat being opened by id holds waits for it and keeps the history", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const chat = w.app.session!.chat_id!
  const history = w.app.transcript.items.length
  const cards = w.app.cards.length
  const known = w.app.agentList()[0]!.id
  await w.app.open()
  const moves = holdMoves(w)
  const opening = w.app.open(chat)
  await waitFor(() => moves.waiting() === 1, "the move")
  w.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a })
  await Bun.sleep(20)
  moves.release()
  await opening
  await waitFor(() => w!.app.viewing === known, "the agent")
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.transcript.items.length).toBe(history)
  expect(w.app.cards.length).toBe(cards)
  expect(moves.sent()).toBe(1)
})

// open_agent with no session id while the window moved on from a closed
// thread sent an attach back to it: the new chat's reply was dropped, and
// the window kept showing the closed thread.
test("open_agent for the shown thread does not undo the move on from a closed thread", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const known = w.app.agentList()[0]!.id
  const { Client } = await import("../src/connection/client")
  const other = await Client.connect(w.address)
  try {
    const moves = holdMoves(w)
    await other.request({ type: "session.close", session_id: a })
    await waitFor(() => moves.waiting() === 1, "the new chat")
    w.server.ui({ kind: "action", name: "open_agent", arg: known })
    await Bun.sleep(20)
    moves.release()
    await waitFor(() => w!.app.session?.session_id !== a, "the new chat")
    await Bun.sleep(20)
    expect(w.app.session!.session_id).not.toBe(a)
    expect(moves.sent()).toBe(1)
    expect(failedToOpen(w)).toBe(false)
  } finally {
    other.close()
  }
})

// The lookup kept only the agent's record, and openAgent fetched the same
// transcript again: if that failed, the view stayed empty.
test("open_agent's lookup of an unknown agent shows its transcript from the one reply", async () => {
  w = await agents()
  const server = w.app.server
  const request = server.request.bind(server)
  let asked = 0
  server.request = ((r: { type: string }, attached?: unknown) => {
    if (r.type !== "session.agent") return request(r as never, attached as never)
    if (asked++ > 0) return Promise.reject(new Error("asked twice"))
    return Promise.resolve({ agent: agentSeven, events: [{ kind: "text", text: "Seventh at work." }], next: 1 })
  }) as typeof server.request
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7" })
  await waitFor(() => w!.app.viewing === "a7", "the agent")
  await waitFor(() => shown(w!).some((r) => r.includes("Seventh at work.")), "the agent's transcript")
  await Bun.sleep(20)
  expect(asked).toBe(1)
  expect(failedToOpen(w)).toBe(false)
})

// A reply with no agent put undefined in the agents, and the next sort of
// the list threw.
test("open_agent's lookup that comes back with no agent fails and leaves the list whole", async () => {
  w = await agents()
  const server = w.app.server
  const request = server.request.bind(server)
  let asked = 0
  server.request = ((r: { type: string }, attached?: unknown) => {
    if (r.type !== "session.agent") return request(r as never, attached as never)
    if (asked++ === 0) return Promise.resolve({ events: [], next: 0 })
    return Promise.resolve({ agent: agentSeven, events: [{ kind: "text", text: "Seventh at work." }], next: 1 })
  }) as typeof server.request
  const before = w.app.agentList().length
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7" })
  await waitFor(() => failedToOpen(w!), "the error")
  expect(w.app.agents.has("a7")).toBe(false)
  expect(w.app.viewing).toBeUndefined()
  expect(w.app.agentList().length).toBe(before)
  // The bad reply left nothing marked complete: once the agent is known, opening it fetches its transcript.
  w.server.play(w.app.session!.session_id, { kind: "agent", agent: agentSeven } as never)
  await waitFor(() => w!.app.agents.has("a7"), "agent 7")
  w.app.openAgent("a7")
  await waitFor(() => shown(w!).some((r) => r.includes("Seventh at work.")), "the agent's transcript")
  expect(asked).toBe(2)
})

// Once the window was on the thread, an agent not known yet went to
// openAgent, which gave up before marking the choice: the older lookup
// still opened its agent.
test("an open_agent for an unknown agent of the shown thread overtakes an older lookup", async () => {
  for (const order of [["a7", "a8"], ["a8", "a7"]]) {
    w = await agents()
    const a = w.app.session!.session_id
    await w.app.open()
    const lookups = holdAgentLookups(w)
    w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
    await waitFor(() => lookups.asked("a7"), "the first lookup")
    expect(w.app.session!.session_id).toBe(a)
    w.server.ui({ kind: "action", name: "open_agent", arg: "a8", session_id: a })
    await waitFor(() => lookups.asked("a8"), "the later lookup")
    for (const id of order) lookups.answer(id === "a7" ? agentSeven : agentEight)
    await waitFor(() => w!.app.viewing === "a8", "the later agent")
    await Bun.sleep(20)
    expect({ order, viewing: w.app.viewing }).toEqual({ order, viewing: "a8" })
    await w.close()
    w = undefined
  }
})

// Opening and closing another agent put `viewing` back as it was, so a late
// lookup still opened its agent, or showed its error, after the user moved on.
test("open_agent's lookup after the user opened and closed another agent changes nothing and says nothing", async () => {
  for (const ending of ["answer", "refuse"] as const) {
    w = await agents()
    const a = w.app.session!.session_id
    await w.app.open()
    const lookup = holdAgentLookup(w)
    w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
    await waitFor(lookup.asked, "the lookup")
    w.app.openAgent("a1")
    press(w.app, "escape")
    expect(w.app.viewing).toBeUndefined()
    w.app.toast = undefined
    if (ending === "answer") lookup.answer(agentSeven)
    else lookup.refuse()
    await Bun.sleep(20)
    expect({ ending, viewing: w.app.viewing }).toEqual({ ending, viewing: undefined })
    expect(w.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open that agent"))).toBe(false)
    expect(w.app.toastText() ?? "").not.toContain("could not open that agent")
    await w.close()
    w = undefined
  }
})

// open_agent's move to the thread failed after another switch, and its
// error landed in the chat switched to.
test("open_agent's move to a thread that fails after another switch says nothing in the other chat", async () => {
  w = await agents()
  const server = w.app.server
  const request = server.request.bind(server)
  let refuse: (() => void) | undefined
  server.request = ((r: { type: string; session_id?: string }, attached?: unknown) => {
    if (r.type !== "session.open" || r.session_id !== "s-gone") return request(r as never, attached as never)
    return new Promise((_, reject) => {
      refuse = () => reject(new Error("no such session"))
    })
  }) as typeof server.request
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: "s-gone" })
  await waitFor(() => refuse !== undefined, "the move")
  await w.app.open()
  const fresh = w.app.session!.session_id
  w.app.toast = undefined
  refuse!()
  await Bun.sleep(20)
  expect(w.app.session!.session_id).toBe(fresh)
  expect(w.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open that agent"))).toBe(false)
  expect(w.app.toastText() ?? "").not.toContain("could not open that agent")
})

// A lookup that failed after a switch put its error in the chat switched to.
test("open_agent's lookup that fails after a switch says nothing in the other chat", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  await w.app.open()
  const lookup = holdAgentLookup(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: a })
  await waitFor(lookup.asked, "the lookup")
  await w.app.open()
  const fresh = w.app.session!.session_id
  w.app.toast = undefined
  lookup.refuse()
  await Bun.sleep(20)
  expect(w.app.session!.session_id).toBe(fresh)
  expect(w.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("could not open that agent"))).toBe(false)
  expect(w.app.toastText() ?? "").not.toContain("could not open that agent")
})

// open_agent B then C from agent A's view: B's thread showed while the move
// to C was on its way, and Enter sent the draft to B.
test("a thread shown on the way to a later open_agent's thread takes no keys", async () => {
  w = await agents()
  const b = await keptThread(w)
  const c = await keptThread(w)
  w.app.openAgent(w.app.agentList()[0]!.id)
  w.app.composer.set("meant for c")
  const moves = holdMoves(w)
  const server = w.app.server
  const request = server.request.bind(server)
  const sends: string[] = []
  server.request = ((r: { type: string; session_id?: string }, attached?: unknown) => {
    if (r.type === "session.send") sends.push(r.session_id!)
    return request(r as never, attached as never)
  }) as typeof server.request
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
  await waitFor(() => moves.waiting() === 1, "the move to b")
  w.server.ui({ kind: "action", name: "open_agent", arg: "a8", session_id: c })
  await Bun.sleep(20)
  moves.release()
  await waitFor(() => moves.waiting() === 1, "the move to c")
  expect(w.app.session!.session_id).toBe(b)
  expect(w.app.viewing).toBeUndefined()
  press(w.app, "enter")
  type(w.app, "x")
  expect(sends).toEqual([])
  expect(w.app.composer.text()).toBe("meant for c")
  moves.release()
  await waitFor(() => w!.app.session?.session_id === c, "the thread of c")
  await Bun.sleep(20)
  expect(sends).toEqual([])
  expect(w.app.composer.text()).toBe("meant for c")
})

// Both waiters woke on the same reply and each sent its attach: the
// second reply to the thread had no transcript, and it was the one shown.
test("two moves to a thread waiting behind the same attach send one, and the thread keeps its history", async () => {
  w = await agents()
  const b = await keptThread(w)
  const moves = holdMoves(w)
  const opening = w.app.open()
  await waitFor(() => moves.waiting() === 1, "the new chat")
  w.server.ui({ kind: "action", name: "open_session", arg: b })
  w.server.ui({ kind: "action", name: "open_session", arg: b })
  await Bun.sleep(20)
  moves.release()
  await opening
  await waitFor(() => moves.waiting() === 1, "the move to b")
  moves.release()
  await waitFor(() => w!.app.session?.session_id === b, "the thread")
  await Bun.sleep(20)
  expect(moves.sent()).toBe(2)
  expect(w.app.transcript.items.some((i) => i.kind === "user" && i.text === "keep me")).toBe(true)
})

// The waiters ran side by side: open_agent opened its agent, then the older
// open_session's reply took the window away from it.
test("of an open_session and an open_agent waiting for the same move, the later one decides", async () => {
  for (const last of ["open_agent", "open_session"] as const) {
    w = await agents()
    const a = w.app.session!.session_id
    const chat = w.app.session!.chat_id!
    const known = w.app.agentList()[0]!.id
    const b = await keptThread(w)
    await w.app.open()
    const moves = holdMoves(w)
    const opening = w.app.open(chat)
    await waitFor(() => moves.waiting() === 1, "the move")
    const agent = () => w!.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a })
    const session = () => w!.server.ui({ kind: "action", name: "open_session", arg: b })
    if (last === "open_agent") {
      session()
      await Bun.sleep(10)
      agent()
    } else {
      agent()
      await Bun.sleep(10)
      session()
    }
    await Bun.sleep(20)
    moves.release()
    await opening
    await Bun.sleep(20)
    moves.release()
    await Bun.sleep(40)
    const want = last === "open_agent" ? { session: a, viewing: known } : { session: b, viewing: undefined }
    expect({ last, session: w.app.session!.session_id, viewing: w.app.viewing }).toEqual({ last, ...want })
    await w.close()
    w = undefined
  }
})

// The reply cleared the move on its way, and a newer switch read with it
// went at once: the older one waiting then went after it, and won.
test("a switch that comes with the reply of the move on its way overtakes an older one waiting", async () => {
  w = await agents()
  const c = await keptThread(w)
  const d = await keptThread(w)
  const server = w.app.server
  const request = server.request.bind(server)
  let release: (() => void) | undefined
  let sent = 0
  server.request = ((r: { type: string }, attached?: (reply: unknown) => void) => {
    if (r.type !== "session.open") return request(r as never, attached as never)
    sent++
    if (sent > 1) return request(r as never, attached as never)
    return new Promise((resolve, reject) => {
      release = () =>
        request(r as never, ((reply: unknown) => {
          attached?.(reply)
          void w!.app.openSession(d)
        }) as never).then(resolve, reject)
    })
  }) as typeof server.request
  const opening = w.app.open()
  await waitFor(() => release !== undefined, "the new chat")
  w.server.ui({ kind: "action", name: "open_session", arg: c })
  // Released only once the switch to c waits behind it.
  await waitFor(() => (w!.app as unknown as { queued: number }).queued === 1, "the switch to c")
  release!()
  await opening
  await waitFor(() => w!.app.session?.session_id === d, "the thread of d")
  await Bun.sleep(40)
  expect(w.app.session!.session_id).toBe(d)
  expect(sent).toBe(2)
})

// The shown thread, left for another one on its way, was closed: the move
// on from it went at once, overtook the move, and the window ended in a new chat.
test("closing the thread a window is leaving does not undo the move on its way", async () => {
  w = await agents()
  const b = await keptThread(w)
  const c = await keptThread(w)
  await w.app.openSession(b)
  const { Client } = await import("../src/connection/client")
  const other = await Client.connect(w.address)
  try {
    const moves = holdMoves(w)
    const opening = w.app.openSession(c)
    await waitFor(() => moves.waiting() === 1, "the move to c")
    await other.request({ type: "session.close", session_id: b })
    await waitFor(() => !w!.app.threads.has(b), "the close")
    await Bun.sleep(20)
    moves.release()
    await opening
    await Bun.sleep(40)
    expect(w.app.session!.session_id).toBe(c)
    expect(moves.sent()).toBe(1)
  } finally {
    other.close()
  }
})

// The gate on a thread shown on the way took every key: with a move that
// never came back, the user could not stop or quit.
test("a thread shown on the way still quits on ctrl+c twice or ctrl+d, and takes no paste", async () => {
  w = await agents()
  const b = await keptThread(w)
  const c = await keptThread(w)
  // A thread with no card, which would take ctrl+c.
  await w.app.openSession(b)
  const moves = holdMoves(w)
  void w.app.open()
  await waitFor(() => moves.waiting() === 1, "the new chat")
  void w.app.openSession(c)
  await Bun.sleep(10)
  expect(w.app.cards.length).toBe(0)
  w.app.composer.set("draft")
  w.app.pasted("more")
  w.app.paste("/tmp/x.txt")
  expect(w.app.composer.text()).toBe("draft")
  // Ctrl+C keeps the draft (it is the thread on the way's) and arms the quit.
  press(w.app, { name: "char", char: "c", ctrl: true })
  expect(w.app.composer.text()).toBe("draft")
  expect(w.app.toastText()).toBe("Press Ctrl+C again to quit")
  press(w.app, { name: "char", char: "d", ctrl: true })
  expect(w.app.quit).toBeFalsy()
  w.app.composer.set("")
  press(w.app, { name: "char", char: "d", ctrl: true })
  expect(w.app.quit).toBe(true)
})

/** Puts the window, on the thread with agent 2's card, on its way back to that same thread: the card stays shown. */
async function reopening(w: World) {
  const a = w.app.session!.session_id
  const chat = w.app.session!.chat_id!
  const moves = holdMoves(w)
  const opening = w.app.open(chat)
  await waitFor(() => moves.waiting() === 1, "the chat")
  const again = w.app.openSession(a)
  await Bun.sleep(10)
  expect(w.app.cards.length).toBe(1)
  return {
    moves,
    done: async () => {
      moves.release()
      await opening
      await waitFor(() => moves.waiting() === 1, "the second move")
      moves.release()
      await again
      await Bun.sleep(20)
      expect(w.app.cards.length).toBe(1)
    },
  }
}

const ctrl = (char: string) => ({ name: "char" as const, char, ctrl: true })
const approved = (w: World) => w.server.received.some((m) => m.type === "session.approve")

// A card on a thread shown on the way could not be answered (it takes no
// keys) and kept ctrl+c from quitting, and ctrl+d needed an empty draft:
// nothing quit. Ctrl+D also quit with a card shown.
test("a thread shown on the way with a card and a draft still quits on ctrl+c twice; ctrl+d does not quit over the card", async () => {
  w = await agents()
  w.app.composer.set("draft")
  const way = await reopening(w)
  w.app.composer.set("")
  press(w.app, ctrl("d"))
  expect(w.app.quit).toBeFalsy()
  w.app.composer.set("draft")
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBeFalsy()
  press(w.app, ctrl("c"))
  expect(w.app.quit).toBe(true)
  await way.done()
})

// Keys dropped on the way did not count as typing: the card, still shown
// when the move ended, was past its guard, and a reflex Enter approved it.
test("keys and pastes dropped on the way hold the guard of a card still shown after it", async () => {
  for (const how of ["key", "paste"] as const) {
    w = await agents()
    const way = await reopening(w)
    w.advance(GUARD_MS)
    if (how === "key") press(w.app, { name: "char", char: "x" })
    else w.app.pasted("x")
    await way.done()
    press(w.app, "enter")
    await Bun.sleep(20)
    expect({ how, approved: approved(w) }).toEqual({ how, approved: false })
    w.advance(GUARD_MS)
    press(w.app, "enter")
    await waitFor(() => approved(w!), "the approval")
    await w.close()
    w = undefined
  }
})

// Paste detection held a typed character for a moment: one typed at the
// end of the move came out after it, and answered the card.
test("a character typed on the way and still held by paste detection is dropped when the move ends", async () => {
  w = await agents()
  const way = await reopening(w)
  w.advance(GUARD_MS)
  w.app.input({ name: "char", char: "1" })
  await way.done()
  w.advance(GUARD_MS)
  w.app.tick()
  await Bun.sleep(20)
  expect(approved(w)).toBe(false)
  expect(w.app.cards.length).toBe(1)
})

// The shown thread was closed in the reply of the move on its way, while
// an open_agent waited behind it: the window moved on to a new chat, and
// the open_agent gave way to it without a word.
test("a thread closed in the reply of a move, with an open_agent waiting, ends on the agent", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const known = w.app.agentList()[0]!.id
  const b = await keptThread(w)
  const server = w.app.server
  const request = server.request.bind(server)
  const held: (() => void)[] = []
  let sent = 0
  server.request = ((r: { type: string; session_id?: string }, attached?: (reply: unknown) => void) => {
    if (r.type !== "session.open") return request(r as never, attached as never)
    sent++
    if (r.session_id !== b) return request(r as never, attached as never)
    return new Promise((resolve, reject) =>
      held.push(() =>
        request(r as never, ((reply: unknown) => {
          attached?.(reply)
          // The server says b is gone, read with its reply.
          ;(w!.app as unknown as { sessionsChanged(m: unknown): void }).sessionsChanged({ type: "sessions.changed", sessions: [], removed: [b] })
        }) as never).then(resolve, reject),
      ),
    )
  }) as typeof server.request
  const opening = w.app.openSession(b)
  await waitFor(() => held.length === 1, "the move to b")
  w.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a })
  await waitFor(() => agentsQueued(w!) === 1, "the open_agent waiting")
  held.shift()!()
  await opening
  await waitFor(() => w!.app.viewing === known, "the agent")
  await Bun.sleep(40)
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.viewing).toBe(known)
  expect(sent).toBe(2)
})

// open_agent for the thread a chat opened by id just showed came while a
// switch waited behind that chat: it opened the agent at once, and the
// older switch then went and took the window away. Without a session_id
// (an agent of the shown thread) it did too.
test("an open_agent read with the reply of a move overtakes an older switch waiting, with or without its session", async () => {
  for (const named of [true, false]) {
    w = await agents()
    const a = w.app.session!.session_id
    const chat = w.app.session!.chat_id!
    const known = w.app.agentList()[0]!.id
    const c = await keptThread(w)
    await w.app.openSession(c)
    const server = w.app.server
    const request = server.request.bind(server)
    const held: (() => void)[] = []
    let sent = 0
    server.request = ((r: { type: string; chat_id?: string }, attached?: (reply: unknown) => void) => {
      if (r.type !== "session.open") return request(r as never, attached as never)
      sent++
      if (r.chat_id !== chat) return request(r as never, attached as never)
      return new Promise((resolve, reject) =>
        held.push(() =>
          request(r as never, ((reply: unknown) => {
            attached?.(reply)
            ;(w!.app as unknown as { action(n: string, arg: string, s?: string): void }).action("open_agent", known, named ? a : undefined)
          }) as never).then(resolve, reject),
        ),
      )
    }) as typeof server.request
    const opening = w.app.open(chat)
    await waitFor(() => held.length === 1, "the chat")
    const switching = w.app.openSession(c)
    await waitFor(() => queued(w!) === 1, "the switch waiting")
    held.shift()!()
    await opening
    await switching
    await waitFor(() => w!.app.viewing === known, "the agent")
    await Bun.sleep(40)
    expect({ named, session: w.app.session!.session_id, viewing: w.app.viewing, sent }).toEqual({ named, session: a, viewing: known, sent: 1 })
    await w.close()
    w = undefined
  }
})

// A switch waiting behind a new chat, to a thread closed meanwhile, still
// went: the server made a new chat for the unknown id.
test("a switch waiting its turn to a thread closed meanwhile is not sent and says so", async () => {
  w = await agents()
  const b = await keptThread(w)
  const { Client } = await import("../src/connection/client")
  const other = await Client.connect(w.address)
  try {
    const moves = holdMoves(w)
    const opening = w.app.open()
    await waitFor(() => moves.waiting() === 1, "the new chat")
    const switching = w.app.openSession(b).then(
      () => undefined,
      (error: Error) => error.message,
    )
    await other.request({ type: "session.close", session_id: b })
    await waitFor(() => !w!.app.threads.has(b), "the close")
    moves.release()
    await opening
    expect(await switching).toBe("that thread was closed")
    await Bun.sleep(20)
    expect(moves.sent()).toBe(1)
  } finally {
    other.close()
  }
})

// open_session to the thread open_agent was moving to sent a second attach,
// whose reply (no transcript: the connection was there) showed the thread
// without its history.
test("open_session and open_agent for the same thread keep its history, in either order", async () => {
  for (const first of ["open_agent", "open_session"] as const) {
    w = await agents()
    const b = await keptThread(w)
    const lookups = holdAgentLookups(w)
    const moves = holdMoves(w)
    const agent = () => w!.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
    const session = () => w!.server.ui({ kind: "action", name: "open_session", arg: b })
    if (first === "open_agent") agent()
    else session()
    await waitFor(() => moves.waiting() === 1, "the first move")
    if (first === "open_agent") session()
    else agent()
    await Bun.sleep(20)
    expect({ first, waiting: moves.waiting() }).toEqual({ first, waiting: 1 })
    moves.release()
    await waitFor(() => w!.app.session?.session_id === b, "the thread")
    // open_agent first: its agent opens once the open_session asked for after it is done.
    if (first === "open_agent") {
      await waitFor(() => moves.waiting() === 1, "the open_session")
      moves.release()
    }
    await waitFor(() => lookups.asked("a7"), "the lookup")
    lookups.answer(agentSeven)
    await Bun.sleep(20)
    moves.release()
    await Bun.sleep(20)
    expect(w.app.session!.session_id).toBe(b)
    expect(w.app.viewing).toBe("a7")
    expect(w.app.transcript.items.some((i) => i.kind === "user" && i.text === "keep me")).toBe(true)
    expect({ first, sent: moves.sent() }).toEqual({ first, sent: first === "open_agent" ? 2 : 1 })
    await w.close()
    w = undefined
  }
})

// open_agent for a thread closed meanwhile did nothing and said nothing.
test("open_agent for a closed thread sends no move and says it could not open the agent", async () => {
  w = await agents()
  const b = await keptThread(w)
  const { Client } = await import("../src/connection/client")
  const other = await Client.connect(w.address)
  try {
    await other.request({ type: "session.close", session_id: b })
    await waitFor(() => !w!.app.threads.has(b), "the close")
    const moves = holdMoves(w)
    w.server.ui({ kind: "action", name: "open_agent", arg: "a7", session_id: b })
    await waitFor(() => failedToOpen(w!), "the error")
    expect(moves.sent()).toBe(0)
  } finally {
    other.close()
  }
})

// An agent not known here, opened while a chat opened by id was on its way,
// gave up before marking the choice: the older lookup still opened its agent.
test("an open_agent for an unknown agent while a chat opens overtakes an older lookup", async () => {
  w = await agents()
  const chat = w.app.session!.chat_id!
  const lookups = holdAgentLookups(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a7" })
  await waitFor(() => lookups.asked("a7"), "the lookup")
  const moves = holdMoves(w)
  const opening = w.app.open(chat)
  await waitFor(() => moves.waiting() === 1, "the chat")
  w.server.ui({ kind: "action", name: "open_agent", arg: "a8" })
  await Bun.sleep(20)
  lookups.answer(agentSeven)
  await Bun.sleep(20)
  expect(w.app.viewing).toBeUndefined()
  moves.release()
  await opening
  await Bun.sleep(20)
  expect(w.app.viewing).toBeUndefined()
})

// An event the window already had (it came live, and again with the
// agent's fetched transcript or late from the server) showed twice.
test("a subagent's event is shown once, however often it comes", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  const id = w.app.session!.session_id
  const done = { kind: "agent_event" as const, agent_id: "a2", index: 2, event: { kind: "text" as const, text: "Applied." } }
  w.server.play(id, done)
  w.server.play(id, done)
  w.server.play(id, { ...done, index: 3, event: { kind: "text" as const, text: "All set." } })
  const texts = () => w!.app.agentTranscript("a2").items.flatMap((i) => (i.kind === "assistant" ? [i.text] : []))
  await waitFor(() => texts().includes("All set."), "the last event")
  expect(texts()).toEqual(["Applied.", "All set."])
})

test("open_session (the agents dashboard's enter on a background session) switches to that session and lets the old one go", async () => {
  w = await world()
  const first = w.app.session!.session_id
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const other = await background.request({ type: "session.open", cwd: "/work/elsewhere" })
    const id = other.session.session_id
    expect(id).not.toBe(first)
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    expect(w.app.session!.cwd).toBe("/work/elsewhere")
    expect(w.server.received.some((m) => m.type === "session.open" && m.session_id === id)).toBe(true)
    // The new chat it leaves was never written in: the server ends it.
    await waitFor(() => !w!.app.threads.has(first), "the fresh chat to end")
  } finally {
    background.close()
  }
})

test("open_chat (a plugin's search hit) opens that stored chat", async () => {
  w = await world()
  w.server.ui({ kind: "action", name: "open_chat", arg: "chat-1" })
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  expect(w.server.received.some((m) => m.type === "session.open" && m.chat_id === "chat-1")).toBe(true)
  expect(w.app.transcript.items.map((i) => i.kind)).toEqual(["user", "tool", "assistant"])
})

test("an action this client does not know is ignored", async () => {
  w = await world()
  const before = w.app.session!.session_id
  // A newer server's action, which this version's types do not name.
  w.server.ui({ kind: "action", name: "from_the_future" as unknown as "toast", arg: "x" })
  w.server.ui({ kind: "action", name: "toast", arg: "still here" })
  await waitFor(() => w!.app.toastText() === "still here", "the next action")
  expect(w.app.session!.session_id).toBe(before)
  expect(w.app.quit).toBeFalsy()
})

test("compose puts a plugin's text in the input to edit and send", async () => {
  w = await world()
  w.server.ui({ kind: "action", name: "compose", arg: "/dispatch edit\nTitle\n\nBody" })
  await waitFor(() => w!.app.composer.text() === "/dispatch edit\nTitle\n\nBody", "the text in the input")
})

test("toast shows a plugin's text for a moment, outside the transcript", async () => {
  w = await world()
  const items = w.app.transcript.items.length
  w.server.ui({ kind: "action", name: "toast", arg: "Dispatched #12" })
  await waitFor(() => w!.app.toastText() === "Dispatched #12", "the toast")
  expect(w.app.transcript.items.length).toBe(items)
  w.advance(TOAST_MS + 1)
  expect(w.app.toastText()).toBeUndefined()
})

// G1: the guard ran while the subagent's view hid the card.
test("a card hidden by a subagent's view waits out its guard once the view closes", async () => {
  w = await agents()
  w.app.openAgent("a1")
  w.advance(5 * GUARD_MS)
  press(w.app, "escape")
  expect(w.app.viewing).toBeUndefined()
  press(w.app, { name: "char", char: "1" })
  expect(w.app.cards).toHaveLength(1)
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "1" })
  expect(w.app.cards).toEqual([])
})

// Ctrl+O in an agent's view toggled the main chat hidden under it.
test("ctrl+o in an agent's view unfolds the agent's tools, not the main chat's", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  w.app.openAgent("a1")
  const t = w.app.agentTranscript("a1")
  t.apply({ kind: "tool_call", id: "t-ctrl-o", name: "Read", input: { file_path: "/work/demo/x.rs" } })
  t.apply({ kind: "tool_result", id: "t-ctrl-o", output: "1\n2", is_error: false })
  const index = t.items.findIndex((i) => i.kind === "tool" && i.tool.id === "t-ctrl-o")
  const mainOpen = () => w!.app.transcript.items.map((_, i) => w!.app.isExpanded(i))
  const before = mainOpen()
  press(w.app, { name: "char", char: "o", ctrl: true })
  expect(w.app.agentExpanded.has(index)).toBe(true)
  expect(mainOpen()).toEqual(before)
  press(w.app, { name: "char", char: "o", ctrl: true })
  expect(w.app.agentExpanded.has(index)).toBe(false)
})

test("open_agent with another thread moves the window there and shows the agent; esc sends the script its back key", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  const first = w.app.session!.session_id
  await w.app.open()
  expect(w.app.session!.session_id).not.toBe(first)
  w.server.ui({ kind: "action", name: "open_agent", arg: "a2", session_id: first, back: "ctrl+b" })
  await waitFor(() => w!.app.session?.session_id === first && w!.app.viewing === "a2", "agent 2 of the first thread")
  await waitFor(() => shown(w!).some((r) => r.startsWith("│● Run psql")), "agent 2's transcript")
  press(w.app, "escape")
  expect(w.app.viewing).toBeUndefined()
  await waitFor(() => w!.server.keys.some((k) => k.type === "ui.key" && k.key === "ctrl+b" && k.view === undefined), "the back key")
})

test("a key a script bound, pressed in an agent's view, closes the view and goes to the script", async () => {
  w = await world({ ...demo, ui: [{ kind: "keys", bindings: [{ key: "ctrl+b", description: "threads" }] }] })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "split it into agents")
  press(w.app, "enter")
  await waitFor(() => w!.app.agents.has("a1"), "agent 1")
  w.app.openAgent("a1")
  expect(w.app.viewing).toBe("a1")
  press(w.app, { name: "char", char: "b", ctrl: true })
  expect(w.app.viewing).toBeUndefined()
  await waitFor(() => w!.server.keys.some((k) => k.type === "ui.key" && k.key === "ctrl+b"), "ctrl+b to the script")
})

/** The server says `removed` are gone, as a notice read at once. */
const closed = (w: World, removed: string[]) =>
  (w.app as unknown as { sessionsChanged(m: unknown): void }).sessionsChanged({ type: "sessions.changed", sessions: [], removed })

// The shown thread was closed while a move was on its way, then the thread
// the move showed was closed too, read with its reply: the second move on
// found the first waiting and gave up, the first found the window elsewhere,
// and the window stayed on a closed thread.
test("closing the shown thread, then the thread the move on its way shows, still moves on to a new chat", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const b = await keptThread(w)
  const server = w.app.server
  const request = server.request.bind(server)
  let release: (() => void) | undefined
  server.request = ((r: { type: string; session_id?: string }, attached?: (reply: unknown) => void) => {
    if (r.type !== "session.open" || r.session_id !== b) return request(r as never, attached as never)
    return new Promise((resolve, reject) => {
      release = () =>
        request(r as never, ((reply: unknown) => {
          attached?.(reply)
          closed(w!, [b])
        }) as never).then(resolve, reject)
    })
  }) as typeof server.request
  const opening = w.app.openSession(b)
  await waitFor(() => release !== undefined, "the move to b")
  closed(w, [a])
  release!()
  await opening
  await waitFor(() => ![a, b].includes(w!.app.session!.session_id), "the new chat")
  expect(w.app.transcript.items.some((i) => i.kind === "notice" && i.text.includes("was closed"))).toBe(true)
})

// The agent opened once its own move landed, though a newer move waited
// behind it; its view then sent Esc's back key to the thread on the way.
test("open_agent gives way to a move asked for while its own was on its way; a view on the way sends the script no keys", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const known = w.app.agentList()[0]!.id
  const b = await keptThread(w)
  await w.app.openSession(b)
  const moves = holdMoves(w)
  w.server.ui({ kind: "action", name: "open_agent", arg: known, session_id: a, back: "ctrl+b" })
  await waitFor(() => moves.waiting() === 1, "the move to a")
  // A move to a again waits for it, and so does the move back to b after that one.
  const again = w.app.openSession(a)
  const opening = w.app.openSession(b)
  await waitFor(() => queued(w!) === 2, "the moves waiting")
  moves.release()
  await again
  await waitFor(() => moves.waiting() === 1, "the move back to b")
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.viewing).toBeUndefined()
  // A view opened on the way: Esc closes it and sends the script nothing.
  w.app.openAgent(known)
  ;(w.app as unknown as { viewBack: string }).viewBack = "ctrl+b"
  press(w.app, "escape")
  expect(w.app.viewing).toBeUndefined()
  moves.release()
  await opening
  await Bun.sleep(20)
  expect(w.app.session!.session_id).toBe(b)
  expect(w.app.viewing).toBeUndefined()
  expect(w.server.keys.some((k) => k.type === "ui.key" && k.key === "ctrl+b")).toBe(false)
  expect(failedToOpen(w)).toBe(false)
})

/** Puts the window on its way: to chat `via` (a new one if none), then back to its thread, both held. */
async function onTheWay(w: World, via?: string) {
  const a = w.app.session!.session_id
  const moves = holdMoves(w)
  const opening = w.app.open(via)
  await waitFor(() => moves.waiting() === 1, "the chat")
  const again = w.app.openSession(a)
  await waitFor(() => queued(w) === 1, "the move back waiting")
  moves.release()
  await opening
  await waitFor(() => moves.waiting() === 1, "the move back")
  return async () => {
    moves.release()
    await again
  }
}

// Paste detection held the first chunk of a console paste when the move
// ended, and dropped it without a mark: the next chunk's leading Enter
// sent the draft to the thread just shown.
test("an Enter right after a paste dropped at the end of a move goes on with the paste, and sends nothing", async () => {
  w = await world()
  // Written in, so leaving it keeps it.
  w.server.play(w.app.session!.session_id, { kind: "user", text: "keep me" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "user"), "the message")
  w.app.composer.set("draft")
  const done = await onTheWay(w)
  for (const c of "abc") {
    w.app.input({ name: "char", char: c })
    w.advance(1)
  }
  await done()
  w.advance(5)
  w.app.input({ name: "enter" })
  w.advance(200)
  w.app.tick()
  await Bun.sleep(20)
  expect(w.server.received.some((m) => m.type === "session.send")).toBe(false)
  expect(w.app.composer.text()).toStartWith("draft")
})

const settings: UiPiece = {
  kind: "form",
  key: "settings:demo",
  title: "demo settings",
  rev: "r1",
  fields: [{ id: "every", label: "Every", kind: { type: "number", integer: true }, value: 4, default: 4 }],
}

// Keys a subagent's view or a script's form takes on the way, still held
// by paste detection when the move ended, were dropped with the chat's.
test("keys held on the way for an agent's view or a script's form reach it after the move", async () => {
  for (const top of ["view", "form"] as const) {
    w = await agents()
    const [first, second] = w.app.agentList()
    // On the way through its own chat, which shows its agents.
    const done = await onTheWay(w, w.app.session!.chat_id!)
    if (top === "view") {
      w.app.openAgent(first!.id)
      w.app.input({ name: "char", char: "]" })
    } else {
      w.server.ui(settings)
      await waitFor(() => w!.app.screens.get("settings:demo")?.form !== undefined, "the form")
      press(w.app, "enter")
      for (const c of "56") {
        w.app.input({ name: "char", char: c })
        w.advance(1)
      }
    }
    await done()
    w.advance(200)
    w.app.tick()
    const got = top === "view" ? w.app.viewing : w.app.screens.get("settings:demo")?.form?.editing?.text
    expect({ top, got }).toEqual({ top, got: top === "view" ? second!.id : "456" })
    await w.close()
    w = undefined
  }
})

// B opened by chat id went at once, C waited and went after it, and D went
// at once while C was on its way: C's end let B take keys while D was
// still on its way, and Enter sent the draft to B.
test("a thread shown on the way takes no keys until a third move that went at once lands", async () => {
  w = await agents()
  const b = await keptThread(w)
  const c = await keptThread(w)
  const d = await keptThread(w)
  const chat = w.app.threads.get(b)!.chat_id!
  const moves = holdMoves(w)
  const sends = watchSends(w)
  const toB = w.app.open(chat)
  await waitFor(() => moves.waiting() === 1, "the move to b")
  const toC = w.app.openSession(c)
  await Bun.sleep(10)
  moves.next()
  await toB
  await waitFor(() => moves.waiting() === 1, "the move to c")
  const between = w.app.session!.session_id
  expect([c, d]).not.toContain(between)
  const toD = w.app.openSession(d)
  await waitFor(() => moves.waiting() === 2, "the move to d")
  moves.next()
  await toC
  w.app.composer.set("meant for d")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await Bun.sleep(20)
  expect(sends).toEqual([])
  expect(w.app.composer.text()).toBe("meant for d")
  expect(w.app.session!.session_id).toBe(between)
  moves.next()
  await toD
  await Bun.sleep(20)
  expect(w.app.session!.session_id).toBe(d)
  expect(sends).toEqual([])
})

// The older open_agent's lookup decided it still stood before its await
// gave way; a newer open_agent read in the same chunk opened its agent,
// then the older one opened its own over it.
test("an older open_agent that resumes after a newer one opened its agent changes nothing", async () => {
  w = await agents()
  const known = w.app.agentList()[0]!.id
  const id = w.app.session!.session_id
  const app = w.app as unknown as { ui: (m: unknown) => void; event: (m: unknown) => void }
  app.ui({ type: "ui", ui_id: "u1", piece: { kind: "action", name: "open_agent", arg: "a7" } })
  app.event({ type: "event", session_id: id, event: { kind: "agent", agent: agentSeven } })
  app.ui({ type: "ui", ui_id: "u2", piece: { kind: "action", name: "open_agent", arg: known } })
  expect(w.app.viewing).toBe(known)
  await Bun.sleep(20)
  expect(w.app.viewing).toBe(known)
})

// The approval being edited on A went when B, shown only on the way back
// to A, came in: A came back with the card but not the edit.
test("an approval being edited survives a thread shown on the way back to its thread", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const b = await keptThread(w)
  const chat = w.app.threads.get(b)!.chat_id!
  w.advance(GUARD_MS)
  w.app.composer.set("my draft")
  press(w.app, { name: "char", char: "e" })
  const editing = w.app.editing
  expect(editing).toBeDefined()
  w.app.composer.set("edited input")
  const moves = holdMoves(w)
  const toB = w.app.open(chat)
  await waitFor(() => moves.waiting() === 1, "the move to b")
  const back = w.app.openSession(a)
  await Bun.sleep(10)
  moves.next()
  await toB
  await waitFor(() => moves.waiting() === 1, "the move back")
  expect(w.app.session!.session_id).not.toBe(a)
  moves.next()
  await back
  await Bun.sleep(20)
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.editing).toBe(editing)
  expect(w.app.composer.text()).toBe("edited input")
  press(w.app, "escape")
  expect(w.app.composer.text()).toBe("my draft")
})

// B landed but its reply was overtaken by C, which failed: the connection
// stayed on B while the window showed A, and opening B again got no
// transcript, so B showed empty.
test("a move that fails after the one it overtook landed takes the connection back to the shown thread", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const b = await keptThread(w)
  const c = await keptThread(w)
  const moves = holdMoves(w)
  const toB = w.app.openSession(b)
  await waitFor(() => moves.waiting() === 1, "the move to b")
  const toC = w.app.openSession(c).catch((error) => error)
  await waitFor(() => moves.waiting() === 2, "the move to c")
  moves.next()
  await toB
  moves.next(false)
  expect(await toC).toBeInstanceOf(Error)
  await waitFor(() => moves.waiting() === 1, "the move back")
  moves.next()
  await Bun.sleep(20)
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.cards.length).toBe(1)
  const again = w.app.openSession(b)
  await waitFor(() => moves.waiting() === 1, "the move to b again")
  moves.next()
  await again
  expect(w.app.session!.session_id).toBe(b)
  expect(w.app.transcript.items.some((i) => i.kind === "user" && i.text === "keep me")).toBe(true)
})

// The server skips some of an agent's events (usage) but counts them, so
// visible indices have gaps and `next` is past the last one, not the count.
test("an agent's events with gaps in their indices show once after a fetch", async () => {
  w = await agents()
  const b = await keptThread(w)
  agentNine(w, b)
  w.server.play(b, { kind: "agent_event", agent_id: "a9", index: 0, event: { kind: "text", text: "One." } })
  w.server.play(b, { kind: "agent_event", agent_id: "a9", index: 2, event: { kind: "text", text: "Two." } })
  await w.app.openSession(b)
  expect(w.app.agents.has("a9")).toBe(true)
  const fetch = holdAgentFetch(w)
  const asked = w.server.received.length
  w.app.openAgent("a9")
  await waitFor(fetch.asked, "the fetch")
  // The reply is built before these come.
  await waitFor(() => w!.server.received.slice(asked).some((m) => m.type === "session.agent"), "the server")
  w.server.play(b, { kind: "agent_event", agent_id: "a9", index: 2, event: { kind: "text", text: "Two." } })
  w.server.play(b, { kind: "agent_event", agent_id: "a9", index: 3, event: { kind: "text", text: "Three." } })
  w.server.play(b, { kind: "agent_event", agent_id: "a2", index: 100, event: { kind: "text", text: "Marker." } })
  await waitFor(() => texts(w!, "a2").includes("Marker."), "the held events")
  let next: number | undefined
  await fetch.answer((reply) => {
    next = reply.next
    return reply
  })
  await waitFor(() => texts(w!, "a9").includes("Three."), "the live event")
  expect(next).toBe(3)
  expect(texts(w, "a9")).toEqual(["One.", "Two.", "Three."])
})
