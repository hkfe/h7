// Subagents: asking from the main chat (aneed-1) and switching in (aswitch-1).

import { afterEach, expect, test } from "bun:test"

import { viewOf, withView } from "../mock/view"
import { frame, frameText, screen } from "../src/ui/screen"
import { char, ctrl } from "../src/input/key"
import { WINDOW_MS } from "../src/input/burst"
import { GUARD_MS, TOAST_MS } from "../src/state/app"
import { type World, demo, hasText, press, type, waitFor, world } from "./helpers"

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

test("an agent's answer the server refuses is not recorded; the one it takes is, once", async () => {
  w = await agents()
  w.server.refuse.set("session.approve", "could not keep the rule")
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.cards.length === 1, "the card back")
  expect(w.app.transcript.items.some((i) => i.kind === "record")).toBe(false)
  w.server.refuse.delete("session.approve")
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "record"), "the record")
  expect(w.app.transcript.items.filter((i) => i.kind === "record")).toHaveLength(1)
})

// The server takes the answer a moment after the agent goes on: the
// record stays where the answer was given, not after what came meanwhile.
test("an agent's answer taken late is recorded where it was given", async () => {
  w = await agents()
  w.server.slow.set("session.approve", 300)
  const at = w.app.transcript.items.length
  press(w.app, { name: "char", char: "1" })
  // The agent goes on before the server's reply comes.
  w.server.play(w.app.session!.session_id, { kind: "text", text: "meanwhile" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "record"), "the record")
  const items = w.app.transcript.items
  expect(items.findIndex((i) => i.kind === "record")).toBe(at)
  // What came while the server took it stays after the record.
  expect(items.findIndex((i) => i.kind === "assistant" && JSON.stringify(i).includes("meanwhile"))).toBeGreaterThan(at)
})

// The server took the answer only after the window moved to another
// thread: the record belongs to the thread it was given in, not this one.
test("an agent's answer taken after the window moved on is not recorded in the new thread", async () => {
  w = await agents()
  w.server.slow.set("session.approve", 100)
  press(w.app, { name: "char", char: "1" })
  const before = w.app.session!.session_id
  await w.app.open()
  expect(w.app.session!.session_id).not.toBe(before)
  await waitFor(() => w!.server.received.some((m) => m.type === "session.approve"), "the answer")
  await Bun.sleep(200)
  expect(w.app.transcript.items.some((i) => i.kind === "record")).toBe(false)
})

test("two asks: `1 of 2` on the box and the next one under the options", async () => {
  w = await agents()
  const input = { command: "cargo test" }
  w.app.cards.push({ kind: "approval", requestId: "x", tool: "Bash", input, view: viewOf("Bash", input), agentId: "a1" })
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

test("/clear in a thread from another folder starts the new chat in the thread's folder, not the window's", async () => {
  w = await world()
  expect(w.app.cwd).toBe("/work/demo")
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const other = await background.request({ type: "session.open", cwd: "/work/elsewhere" })
    const id = other.session.session_id
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    const opens = w.server.received.filter((m) => m.type === "session.open").length
    // `/clear` reaches the window as this action.
    w.server.ui({ kind: "action", name: "clear_screen" })
    await waitFor(() => w!.app.session !== undefined && w!.app.session.session_id !== id, "the new chat")
    expect(w.app.session!.cwd).toBe("/work/elsewhere")
    const open = w.server.received.filter((m) => m.type === "session.open").slice(opens)
    expect(open).toHaveLength(1)
    // The switch itself lists the folder's chats: only the ones after `/clear`'s
    // open count (one socket, so the switch's list reaches the server first).
    const listed = w.server.received.indexOf(open[0]!) + 1
    expect(open[0]).toMatchObject({ cwd: "/work/elsewhere" })
    expect(open[0]).not.toHaveProperty("chat_id")
    // The home screen lists the shown folder's chats, not the window's.
    const later = () => w!.server.received.slice(listed).filter((m) => m.type === "chats.list")
    await waitFor(() => later().length > 0, "the recent chats")
    expect(later()).toEqual([expect.objectContaining({ scope: "here", cwd: "/work/elsewhere" })])
    // Ctrl+R ranks chats against the same folder, and labels its chats `here`.
    await w.app.openChatPicker()
    expect(later().at(-1)).toMatchObject({ scope: "all", cwd: "/work/elsewhere" })
    expect(w.app.here()).toBe("/work/elsewhere")
    const rows = shown(w, 100, 30)
    expect(rows.some((r) => /\bhere\s+\S+( ago)?\s*│$/.test(r))).toBe(true)
  } finally {
    background.close()
  }
})

test("an open chat picker closes when the shown chat switches under it", async () => {
  w = await world()
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const other = await background.request({ type: "session.open", cwd: "/work/elsewhere" })
    const id = other.session.session_id
    await w.app.openChatPicker()
    expect(w.app.picker?.kind).toBe("chats")
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    expect(w.app.picker).toBeUndefined()
  } finally {
    background.close()
  }
})

test("a draft is not sent to the chat a plugin switched to under the chat picker", async () => {
  w = await world()
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const other = await background.request({ type: "session.open", cwd: "/work/elsewhere" })
    const id = other.session.session_id
    w.app.composer.set("meant for the first chat")
    await w.app.openChatPicker()
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    expect(w.app.picker).toBeUndefined()
    // The first chat's draft stayed with it (a draft per thread).
    expect(w.app.composer.text()).toBe("")
    w.app.composer.set("a draft here")
    // A reflex Enter meant for the picker does not send the draft here.
    press(w.app, "enter")
    expect(w.server.received.some((m) => m.type === "session.send")).toBe(false)
    expect(w.app.composer.text()).toBe("a draft here")
    w.advance(GUARD_MS)
    press(w.app, "enter")
    await waitFor(() => w!.server.received.some((m) => m.type === "session.send"), "the send")
  } finally {
    background.close()
  }
})

test("a pick waiting behind the chat picker is titled for the chat it is about after a switch", async () => {
  w = await world()
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const first = w.app.session!.session_id
    w.app.threads.set(first, { ...w.app.session!, title: "Release prep" })
    const other = await background.request({ type: "session.open", cwd: "/work/elsewhere" })
    const id = other.session.session_id
    const ui = w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, first)
    await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
    await w.app.openChatPicker()
    expect(w.app.picker?.kind).toBe("chats")
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    const picker = w.app.picker
    expect(picker?.kind).toBe("pick")
    if (picker?.kind !== "pick") return
    expect(picker.title).toBe("Allow git? · Release prep")
    expect(picker.sessionId).toBe(first)
    w.advance(GUARD_MS)
    press(w.app, "enter")
    const replies = () => w!.server.received.filter((m) => m.type === "ui.reply")
    await waitFor(() => replies().length === 1, "the reply")
    expect(replies()[0]).toMatchObject({ ui_id: ui, value: 0 })
  } finally {
    background.close()
  }
})

/** Holds the window's Ctrl+R chat lists until the result is given: true lets them go, false fails them. */
function holdChats(w: World): (ok: boolean) => void {
  const request = w.client.request.bind(w.client)
  let gate!: (ok: boolean) => void
  const given = new Promise<boolean>((resolve) => {
    gate = resolve
  })
  w.client.request = (async (...args: Parameters<typeof request>) => {
    const message = args[0]
    if (message.type === "chats.list" && message.scope === "all" && !(await given)) throw new Error("connection lost")
    return request(...args)
  }) as typeof w.client.request
  return gate
}

/** A thread another window opened in another folder; its id. */
async function elsewhere(w: World): Promise<{ id: string; close: () => void }> {
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  const other = await background.request({ type: "session.open", cwd: "/work/elsewhere" })
  return { id: other.session.session_id, close: () => background.close() }
}

async function switchTo(w: World, id: string) {
  w.server.ui({ kind: "action", name: "open_session", arg: id })
  await waitFor(() => w.app.session?.session_id === id, "the switch")
}

test("a draft is not sent to the chat switched to while Ctrl+R's list is on its way", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    const give = holdChats(w)
    w.app.composer.set("meant for the first chat")
    const asked = w.app.openChatPicker()
    await switchTo(w, other.id)
    // The first chat's draft stayed with it (a draft per thread).
    expect(w.app.composer.text()).toBe("")
    w.app.composer.set("a draft here")
    // A reflex Enter meant for the picker does not send the draft here.
    press(w.app, "enter")
    expect(w.server.received.some((m) => m.type === "session.send")).toBe(false)
    expect(w.app.composer.text()).toBe("a draft here")
    give(true)
    await asked
    expect(w.app.picker).toBeUndefined()
    w.advance(GUARD_MS)
    press(w.app, "enter")
    await waitFor(() => w!.server.received.some((m) => m.type === "session.send"), "the send")
  } finally {
    other.close()
  }
})

test("a Ctrl+R list that fails after a switch puts no error in the chat shown", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    const give = holdChats(w)
    const asked = w.app.openChatPicker()
    await switchTo(w, other.id)
    give(false)
    await asked
    expect(JSON.stringify(w.app.transcript.items)).not.toContain("could not list chats")
  } finally {
    other.close()
  }
})

test("keys held for the chat picker are dropped when it closes on a switch", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    await w.app.openChatPicker()
    // Typed faster than paste detection hands keys on (a Windows paste).
    for (const c of "query") w.app.input(char(c))
    await switchTo(w, other.id)
    w.app.composer.set("draft")
    // The console hands on the paste's next chunk after the switch.
    for (const c of " more") w.app.input(char(c))
    w.advance(WINDOW_MS + 1)
    w.app.tick()
    w.app.pasted("and the end")
    expect(w.app.composer.text()).toBe("draft")
    // Once the guard ends, a paste goes into the composer again.
    w.advance(GUARD_MS)
    w.app.pasted(" here")
    expect(w.app.composer.text()).toBe("draft here")
  } finally {
    other.close()
  }
})

test("Esc and Ctrl+C meant for the chat picker do not act on the chat switched to", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    const interrupts = () => w!.server.received.filter((m) => m.type === "session.interrupt")
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    w.app.composer.set("draft")
    // A busy chat is not interrupted, an idle one keeps its draft.
    w.app.session!.busy = true
    press(w.app, "escape")
    press(w.app, ctrl("c"))
    w.app.session!.busy = false
    press(w.app, ctrl("c"))
    expect(interrupts()).toEqual([])
    expect(w.app.composer.text()).toBe("draft")
    w.advance(GUARD_MS)
    press(w.app, ctrl("c"))
    expect(w.app.composer.text()).toBe("")
    w.app.session!.busy = true
    press(w.app, "escape")
    await waitFor(() => interrupts().length === 1, "the interrupt")
  } finally {
    other.close()
  }
})

test("a second Enter after choosing a chat in the picker does not send the draft", async () => {
  w = await world()
  const sends = () => w!.server.received.filter((m) => m.type === "session.send")
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker !== undefined, "the picker")
  press(w.app, "enter")
  // Before the chat opens, and once it is shown.
  press(w.app, "enter")
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  w.app.composer.set("draft")
  press(w.app, "enter")
  expect(sends()).toEqual([])
  expect(w.app.composer.text()).toBe("draft")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sends().length === 1, "the send")
})

test("a short paste fragment after a switch from the chat picker stays out of the draft", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    await w.app.openChatPicker()
    for (const c of "query") w.app.input(char(c))
    await switchTo(w, other.id)
    w.app.composer.set("draft")
    // Two characters alone are not a paste: they come as keys.
    for (const c of "xy") w.app.input(char(c))
    w.advance(WINDOW_MS + 1)
    w.app.tick()
    press(w.app, "backspace")
    expect(w.app.composer.text()).toBe("draft")
    w.advance(GUARD_MS)
    type(w.app, "!")
    w.advance(WINDOW_MS + 1)
    w.app.tick()
    expect(w.app.composer.text()).toBe("draft!")
  } finally {
    other.close()
  }
})

/** Holds the window's opens of stored chats until the result is given: true lets them go, false fails them. */
function holdOpens(w: World): (ok: boolean) => void {
  const request = w.client.request.bind(w.client)
  let gate!: (ok: boolean) => void
  const given = new Promise<boolean>((resolve) => {
    gate = resolve
  })
  w.client.request = (async (...args: Parameters<typeof request>) => {
    const message = args[0]
    if (message.type === "session.open" && message.chat_id && !(await given)) throw new Error("chat not found")
    return request(...args)
  }) as typeof w.client.request
  return gate
}

/** The window's opens of chats from now on, as they are asked for. */
function watchOpens(w: World, asked: string[] = []): Promise<unknown>[] {
  const request = w.client.request.bind(w.client)
  const opens: Promise<unknown>[] = []
  w.client.request = ((...args: Parameters<typeof request>) => {
    const message = args[0]
    const reply = request(...args)
    if (message.type === "session.open") {
      opens.push(reply.catch(() => undefined))
      if (message.chat_id) asked.push(message.chat_id)
    }
    return reply
  }) as typeof w.client.request
  return opens
}

test("typing after choosing a chat in the picker goes into the draft", async () => {
  w = await world()
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker !== undefined, "the picker")
  press(w.app, "enter")
  type(w.app, " do")
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  w.app.pasted(" not")
  type(w.app, " deploy")
  expect(w.app.composer.text()).toBe(" do not deploy")
})

test("Enter is not held once the chosen chat's open is overtaken by one that fails", async () => {
  w = await world()
  const sends = () => w!.server.received.filter((m) => m.type === "session.send")
  const give = holdOpens(w)
  const asked: string[] = []
  watchOpens(w, asked)
  // The chosen chat's thread has a plugin's status piece.
  w.server.startPieces.push({ kind: "status", key: "ci", text: "ci green" })
  w.app.composer.set("draft")
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker !== undefined, "the picker")
  press(w.app, "enter")
  // A plugin opens a chat the server does not have, before the chosen one comes back.
  w.server.ui({ kind: "action", name: "open_chat", arg: "no-such-chat" })
  await waitFor(() => asked.includes("no-such-chat"), "the second open")
  give(true)
  await waitFor(() => JSON.stringify(w!.app.transcript.items).includes("could not open the chat"), "the error")
  // The overtaken open moved the connection to chat-1 (the thread shown
  // before is gone with it): the window shows where it is, with its history.
  expect(w.app.session?.chat_id).toBe("chat-1")
  expect(JSON.stringify(w.app.transcript.items)).toContain("What is in this folder?")
  expect((w.app as unknown as { on?: string }).on).toBe(w.app.session!.session_id)
  // And its pieces, which the reopen in full sent again.
  await waitFor(() => w!.app.segments.get("ci")?.spans.map((s) => s.text).join("") === "ci green", "the thread's status piece")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sends().length === 1, "the send")
  expect(sends()[0]).toMatchObject({ session_id: w.app.session!.session_id, text: "draft" })
  await waitFor(() => w!.app.transcript.items.some((item) => item.kind === "assistant"), "the reply")
  expect(JSON.stringify(w.app.transcript.items)).not.toContain("could not send")
})

/** Holds the window's opens of chats `ids` until each is given: true lets it go, false fails it. */
function gateOpens(w: World, ids: string[]): (id: string, ok: boolean) => void {
  const request = w.client.request.bind(w.client)
  const gates = new Map<string, { given: Promise<boolean>; give: (ok: boolean) => void }>()
  for (const id of ids) {
    let give!: (ok: boolean) => void
    const given = new Promise<boolean>((resolve) => {
      give = resolve
    })
    gates.set(id, { given, give })
  }
  w.client.request = (async (...args: Parameters<typeof request>) => {
    const message = args[0]
    const gate = message.type === "session.open" && message.chat_id ? gates.get(message.chat_id) : undefined
    if (gate && !(await gate.given)) throw new Error("chat not found")
    return request(...args)
  }) as typeof w.client.request
  return (id, ok) => gates.get(id)!.give(ok)
}

/** Chooses the first chat in the picker, then a script opens `other` before it comes back. */
async function chooseThenOpen(w: World, other: string, asked: string[]) {
  w.app.composer.set("draft")
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  press(w.app, "enter")
  w.server.ui({ kind: "action", name: "open_chat", arg: other })
  await waitFor(() => asked.includes(other), "the second open")
}

// The chosen chat's open settled (overtaken) while the script's was on its
// way: Enter sent what was typed for the chosen chat to the one left.
test("Enter waits while the window shows a thread the connection left", async () => {
  w = await world()
  const sends = () => w!.server.received.filter((m) => m.type === "session.send")
  const gate = gateOpens(w, ["chat-1", "no-such-chat"])
  const asked: string[] = []
  watchOpens(w, asked)
  const left = w.app.session!.session_id
  await chooseThenOpen(w, "no-such-chat", asked)
  gate("chat-1", true)
  const on = () => (w!.app as unknown as { on?: string }).on
  await waitFor(() => on() !== left, "the overtaken open")
  await Bun.sleep(20)
  expect(w.app.session?.session_id).toBe(left)
  type(w.app, " for chat-1")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await Bun.sleep(20)
  expect(sends()).toEqual([])
  gate("no-such-chat", true)
  await waitFor(() => JSON.stringify(w!.app.transcript.items).includes("could not open the chat"), "the error")
  expect(w.app.session?.chat_id).toBe("chat-1")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sends().length === 1, "the send")
  expect(sends()[0]).toMatchObject({ session_id: on(), text: "draft for chat-1" })
})

// The window's open of the thread the connection is on failed too, and
// that failure started another, without end.
test("a failed reopen after a failed open is not tried again", async () => {
  w = await world()
  const gate = gateOpens(w, ["chat-1", "no-such-chat"])
  const request = w.client.request.bind(w.client)
  w.client.request = ((...args: Parameters<typeof request>) => {
    if (args[0].type === "session.open" && args[0].session_id) return Promise.reject(new Error("server busy"))
    return request(...args)
  }) as typeof w.client.request
  const asked: string[] = []
  const opens = watchOpens(w, asked)
  await chooseThenOpen(w, "no-such-chat", asked)
  gate("chat-1", true)
  gate("no-such-chat", true)
  await waitFor(() => JSON.stringify(w!.app.transcript.items).includes("could not open the chat"), "the error")
  await Bun.sleep(50)
  // The chosen chat, the script's and one reopen.
  expect(opens).toHaveLength(3)
  expect(JSON.stringify(w.app.transcript.items).match(/could not open the chat/g)).toHaveLength(1)
  // The open that failed first is the one told.
  expect(JSON.stringify(w.app.transcript.items)).toContain("no chat no-such-chat")
})

// Choosing closed the picker, and the guard of a switch before it dropped
// what was typed for the chat chosen.
test("typing for a chat chosen after a switch under the picker is not dropped", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    w.app.composer.set("draft")
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    press(w.app, ctrl("r"))
    await waitFor(() => w!.app.picker?.kind === "chats", "the picker")
    press(w.app, "enter")
    type(w.app, " do")
    await waitFor(() => w!.app.session?.session_id !== other.id, "the chat")
    type(w.app, " not deploy")
    expect(w.app.composer.text()).toBe(" do not deploy")
  } finally {
    other.close()
  }
})

// The later open hid the ask: once the chosen chat showed, its typing was
// dropped as meant for a picker, or the list opened the picker again.
test("Ctrl+R while a chosen chat opens asks for no list", async () => {
  w = await world()
  const lists = () => w!.server.received.filter((m) => m.type === "chats.list" && m.scope === "all")
  const give = holdOpens(w)
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker !== undefined, "the picker")
  press(w.app, "enter")
  press(w.app, ctrl("r"))
  // It says why nothing opens.
  expect(JSON.stringify(w.app.transcript.items)).toContain("Still opening the chat chosen")
  give(true)
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  await Bun.sleep(20)
  expect(lists()).toHaveLength(1)
  expect(w.app.picker).toBeUndefined()
  type(w.app, " do not")
  expect(w.app.composer.text()).toBe(" do not")
})

// Every ask stayed good until a switch or a choice: a late list reset the
// picker being filtered, or opened again one closed with Esc.
test("a chat list asked for before the latest does not replace or reopen the picker", async () => {
  w = await world()
  const request = w.client.request.bind(w.client)
  const late: (() => void)[] = []
  let asks = 0
  w.client.request = (async (...args: Parameters<typeof request>) => {
    // The first and third lists come late.
    if (args[0].type === "chats.list" && args[0].scope === "all" && ++asks % 2 === 1) {
      await new Promise<void>((resolve) => late.push(resolve))
    }
    return request(...args)
  }) as typeof w.client.request
  press(w.app, ctrl("r"))
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker?.kind === "chats", "the picker")
  type(w.app, "fix")
  late.shift()!()
  await Bun.sleep(30)
  expect(w.app.picker?.kind === "chats" && w.app.picker.picker.filter).toBe("fix")
  // A script's resume while it is open, then Esc.
  void w.app.openChatPicker()
  await waitFor(() => late.length === 1, "the third ask")
  press(w.app, "escape")
  late.shift()!()
  await Bun.sleep(30)
  expect(w.app.picker).toBeUndefined()
})

// Asks were told apart by the thread only: a list asked for before a
// switch away and back replaced the picker opened since.
test("a chat list asked for before switching away and back does not replace the picker", async () => {
  w = await world()
  const b = await elsewhere(w)
  const c = await elsewhere(w)
  try {
    await switchTo(w, b.id)
    const request = w.client.request.bind(w.client)
    let release!: () => void
    const released = new Promise<void>((resolve) => {
      release = resolve
    })
    let held = false
    w.client.request = (async (...args: Parameters<typeof request>) => {
      const message = args[0]
      if (message.type === "chats.list" && message.scope === "all" && !held) {
        held = true
        await released
      }
      return request(...args)
    }) as typeof w.client.request
    const first = w.app.openChatPicker()
    await switchTo(w, c.id)
    await switchTo(w, b.id)
    await w.app.openChatPicker()
    const picker = w.app.picker
    expect(picker?.kind).toBe("chats")
    press(w.app, char("q"))
    release()
    await first
    expect(w.app.picker).toBe(picker)
    expect(w.app.picker?.kind === "chats" && w.app.picker.picker.filter).toBe("q")
  } finally {
    b.close()
    c.close()
  }
})

test("Ctrl+V and Alt+V meant for the chat picker attach nothing to the chat switched to", async () => {
  let asked = 0
  w = await world(undefined, undefined, {
    clipboard: async () => {
      asked++
      return new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3])
    },
  })
  const other = await elsewhere(w)
  try {
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    w.app.composer.set("draft")
    press(w.app, ctrl("v"))
    press(w.app, char("v", { alt: true }))
    await Bun.sleep(20)
    expect(asked).toBe(0)
    expect(w.app.composer.text()).toBe("draft")
    w.advance(GUARD_MS)
    press(w.app, ctrl("v"))
    await waitFor(() => w!.app.composer.text() === "draft[Image #1]", "the chip")
  } finally {
    other.close()
  }
})

test("a pick back from behind the chat picker takes no Enter while the chosen chat opens", async () => {
  w = await world()
  const first = w.app.session!.session_id
  w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, first)
  await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
  const give = holdOpens(w)
  await w.app.openChatPicker()
  press(w.app, "enter")
  expect(w.app.picker?.kind).toBe("pick")
  // Drawn: the pick's guard starts now, and runs out before the chat opens.
  w.app.guardLeft()
  w.advance(GUARD_MS * 3)
  press(w.app, "enter")
  expect(w.app.picker?.kind).toBe("pick")
  give(true)
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  // The switch starts its guard again.
  press(w.app, "enter")
  expect(w.app.picker?.kind).toBe("pick")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(w.app.picker).toBeUndefined()
})

test("typing dropped by the switch guard keeps a pick shown meanwhile waiting", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, other.id)
    await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
    w.app.guardLeft()
    // The rest of what was typed at the chat picker, near the end of the guard.
    w.advance(GUARD_MS - 100)
    press(w.app, char("q"))
    // The user is still typing: neither the next character nor Enter answers.
    w.advance(200)
    press(w.app, char("y"))
    w.advance(100)
    press(w.app, "enter")
    expect(w.app.picker?.kind).toBe("pick")
  } finally {
    other.close()
  }
})

test("typing dropped by the switch guard keeps an approval shown meanwhile waiting", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    w.app.cards.push({ kind: "approval", requestId: "r-late", tool: "Bash", input: { command: "rm -rf build" } })
    w.app.guardLeft()
    w.advance(GUARD_MS - 100)
    press(w.app, char("q"))
    // Just after the switch guard: the user is still typing, so neither an answer key nor Enter answers.
    w.advance(150)
    press(w.app, char("y"))
    w.advance(100)
    press(w.app, "enter")
    expect(w.server.received.some((m) => m.type === "session.approve")).toBe(false)
    expect(w.app.cards.length).toBe(1)
  } finally {
    other.close()
  }
})

test("a paste does not change a pick back from behind the chat picker while the chosen chat opens", async () => {
  w = await world()
  const first = w.app.session!.session_id
  w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, first)
  await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
  const give = holdOpens(w)
  await w.app.openChatPicker()
  press(w.app, "enter")
  w.app.guardLeft()
  // The pick's guard runs out before the chat opens: keys and pastes both stay out.
  w.advance(GUARD_MS * 3)
  w.app.pasted("No")
  const picker = w.app.picker
  expect(picker?.kind).toBe("pick")
  if (picker?.kind !== "pick") return
  expect(picker.list.filter).toBe("")
  expect(picker.list.selected).toBe(0)
  give(true)
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
})

test("a Ctrl+R list still on its way when a chat is chosen does not open the picker again", async () => {
  w = await world()
  await w.app.openChatPicker()
  const giveChats = holdChats(w)
  const again = w.app.openChatPicker()
  const giveOpen = holdOpens(w)
  press(w.app, "enter")
  // The late list comes back while the chosen chat still opens.
  giveChats(true)
  await again
  expect(w.app.picker).toBeUndefined()
  giveOpen(true)
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  expect(w.app.picker).toBeUndefined()
})

test("typing after choosing a chat goes into the draft while a second Ctrl+R list is on its way", async () => {
  w = await world()
  await w.app.openChatPicker()
  const give = holdChats(w)
  const again = w.app.openChatPicker()
  press(w.app, "enter")
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  type(w.app, " do")
  w.app.pasted(" it")
  expect(w.app.composer.text()).toBe(" do it")
  give(true)
  await again
  expect(w.app.picker).toBeUndefined()
})

test("a paste that comes as keys in the switch guard stays out when it is handed on after it", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    w.app.composer.set("draft")
    w.advance(GUARD_MS - 50)
    for (const c of "query") w.app.input(char(c))
    w.advance(WINDOW_MS + 60)
    w.app.tick()
    expect(w.app.composer.text()).toBe("draft")
  } finally {
    other.close()
  }
})

test("Enter waits while a chat chosen in the picker is still opening", async () => {
  w = await world()
  const sends = () => w!.server.received.filter((m) => m.type === "session.send")
  const give = holdOpens(w)
  w.app.composer.set("draft")
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker !== undefined, "the picker")
  press(w.app, "enter")
  w.advance(GUARD_MS * 3)
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("draft")
  give(true)
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  // The draft stayed with the chat left (a draft per thread); this one gets its own.
  expect(w.app.composer.text()).toBe("")
  w.app.composer.set("draft")
  press(w.app, "enter")
  expect(w.app.composer.text()).toBe("draft")
  expect(sends()).toEqual([])
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => sends().length === 1, "the send")
})

test("a chat that fails to open leaves no guard for the next switch", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    const give = holdOpens(w)
    w.app.composer.set("draft")
    press(w.app, ctrl("r"))
    await waitFor(() => w!.app.picker !== undefined, "the picker")
    press(w.app, "enter")
    give(false)
    await waitFor(() => JSON.stringify(w!.app.transcript.items).includes("could not open the chat"), "the error")
    w.advance(GUARD_MS)
    // Enter is not held any more, and an unrelated switch later does not guard.
    await switchTo(w, other.id)
    // The draft stayed with the chat left (a draft per thread).
    w.app.pasted(" here")
    expect(w.app.composer.text()).toBe(" here")
  } finally {
    other.close()
  }
})

test("choosing the chat already shown leaves no guard behind", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    press(w.app, ctrl("r"))
    await waitFor(() => w!.app.picker !== undefined, "the picker")
    press(w.app, "enter")
    await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
    w.advance(GUARD_MS)
    const shown = w.app.session!.session_id
    press(w.app, ctrl("r"))
    await waitFor(() => w!.app.picker?.kind === "chats", "the picker")
    const picker = w.app.picker
    if (picker?.kind !== "chats") return
    const at = picker.picker.visible().findIndex((chat) => chat.id === "chat-1")
    expect(at).toBeGreaterThanOrEqual(0)
    picker.picker.selected = at
    const opened = watchOpens(w)
    press(w.app, "enter")
    await waitFor(() => opened.length === 1, "the open")
    // Its reply keeps the chat shown.
    await opened[0]
    expect(w.app.session!.session_id).toBe(shown)
    w.advance(GUARD_MS)
    w.app.composer.set("draft")
    await switchTo(w, other.id)
    // The draft stayed with the chat left (a draft per thread).
    w.app.pasted(" here")
    expect(w.app.composer.text()).toBe(" here")
  } finally {
    other.close()
  }
})

test("Ctrl+C meant for the chat picker does not cancel the pick that comes back after a switch", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    const first = w.app.session!.session_id
    w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, first)
    await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
    await w.app.openChatPicker()
    await switchTo(w, other.id)
    expect(w.app.picker?.kind).toBe("pick")
    press(w.app, ctrl("c"))
    expect(w.app.picker?.kind).toBe("pick")
    expect(w.server.received.some((m) => m.type === "ui.reply")).toBe(false)
  } finally {
    other.close()
  }
})

test("a pick shown for one chat is titled for it after a switch", async () => {
  w = await world()
  const other = await elsewhere(w)
  try {
    const first = w.app.session!.session_id
    w.app.threads.set(first, { ...w.app.session!, title: "Release prep" })
    w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, first)
    await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
    await switchTo(w, other.id)
    const picker = w.app.picker
    expect(picker?.kind === "pick" && picker.title).toBe("Allow git? · Release prep")
  } finally {
    other.close()
  }
})

test("a pick waiting behind the chat picker is titled for its chat when Enter there opens another", async () => {
  w = await world()
  const first = w.app.session!.session_id
  w.app.threads.set(first, { ...w.app.session!, title: "Release prep" })
  w.server.ui({ kind: "pick", title: "Allow git?", options: [{ label: "Yes" }, { label: "No" }] }, first)
  await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
  await w.app.openChatPicker()
  expect(w.app.picker?.kind).toBe("chats")
  press(w.app, "enter")
  await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
  // The chat left was never written in, so the server may end it before
  // the title is read: named, or `another chat`, but never bare.
  const picker = w.app.picker
  expect(picker?.kind === "pick" && picker.sessionId).toBe(first)
  expect(picker?.kind === "pick" && picker.title).toMatch(/^Allow git\? · (Release prep|another chat)$/)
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
test("alt+o in an agent's view unfolds the agent's tools, not the main chat's", async () => {
  w = await agents()
  press(w.app, { name: "char", char: "1" })
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  w.app.openAgent("a1")
  const t = w.app.agentTranscript("a1")
  t.apply(withView({ kind: "tool_call", id: "t-ctrl-o", name: "Read", input: { file_path: "/work/demo/x.rs" } }, t.cwd))
  t.apply({ kind: "tool_result", id: "t-ctrl-o", output: "1\n2", is_error: false })
  const index = t.items.findIndex((i) => i.kind === "tool" && i.tool.id === "t-ctrl-o")
  const mainOpen = () => w!.app.transcript.items.map((_, i) => w!.app.isExpanded(i))
  const before = mainOpen()
  press(w.app, { name: "char", char: "o", alt: true })
  expect(w.app.agentExpanded.has(index)).toBe(true)
  expect(mainOpen()).toEqual(before)
  press(w.app, { name: "char", char: "o", alt: true })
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

// Request ids are only unique within a thread: a card on another thread
// with the same id kept the first one's guard, which had run out, so the
// next Enter answered a card that had just come into sight.
test("a card on another thread with the same request id waits out its own guard", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const id = w.app.cards[0]!.kind === "approval" ? w.app.cards[0]!.requestId : undefined
  await w.app.open()
  // The composer came back after A's card: Enter waits out its guard.
  w.advance(GUARD_MS)
  type(w.app, "split it into agents")
  press(w.app, "enter")
  await waitFor(() => w!.app.cards.length > 0, "the other thread's approval")
  expect(w.app.cards[0]!.kind === "approval" ? w.app.cards[0]!.requestId : undefined).toBe(id)
  w.advance(GUARD_MS)
  expect(w.app.guardLeft()).toBe(0)
  await w.app.openSession(a)
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.guardLeft()).toBe(GUARD_MS)
  press(w.app, { name: "char", char: "1" })
  await Bun.sleep(20)
  expect(w.server.received.some((m) => m.type === "session.approve")).toBe(false)
})

// B -> C -> B sent before any reply: the first B reply was overtaken, C
// failed, and the last B reply had no transcript (the connection was on B
// already), so B showed with no history and no cards.
test("a thread opened again after a move to it was overtaken shows its history and cards", async () => {
  w = await agents()
  const a = w.app.session!.session_id
  const cards = w.app.cards.length
  await w.app.open()
  const b = w.app.session!.session_id
  expect(b).not.toBe(a)
  const moves = [w.app.openSession(a), w.app.open("nope"), w.app.openSession(a)]
  const results = await Promise.allSettled(moves)
  expect(results.map((r) => r.status)).toEqual(["fulfilled", "rejected", "fulfilled"])
  expect(w.app.session!.session_id).toBe(a)
  expect(w.app.transcript.items.some((i) => i.kind === "user")).toBe(true)
  expect(w.app.cards.length).toBe(cards)
})

test("/clear in a thread whose folder is gone starts the new chat in the window's folder, and says so", async () => {
  w = await world()
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const other = await background.request({ type: "session.open", cwd: "/work/gone" })
    const id = other.session.session_id
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    // The folder is deleted while the thread is shown.
    w.server.missing.add("/work/gone")
    const opens = w.server.received.filter((m) => m.type === "session.open").length
    w.server.ui({ kind: "action", name: "clear_screen" })
    await waitFor(() => w!.app.session !== undefined && w!.app.session.session_id !== id, "the new chat")
    expect(w.app.session!.cwd).toBe("/work/demo")
    const open = w.server.received.filter((m) => m.type === "session.open").slice(opens)
    expect(open.map((m) => (m as { cwd: string }).cwd)).toEqual(["/work/gone", "/work/demo"])
    await waitFor(() => hasText(w!.app, "could not start a new chat in /work/gone"), "the notice")
    expect(hasText(w.app, "this one is in /work/demo")).toBe(true)
  } finally {
    background.close()
  }
})

test("/clear does not replace a chat opened while its new chat was on its way", async () => {
  w = await world()
  const { Client } = await import("../src/connection/client")
  const background = await Client.connect(w.address)
  try {
    const other = await background.request({ type: "session.open", cwd: "/work/gone" })
    const id = other.session.session_id
    w.server.ui({ kind: "action", name: "open_session", arg: id })
    await waitFor(() => w!.app.session?.session_id === id, "the switch")
    w.server.missing.add("/work/gone")
    // The /clear open is held until a plugin's open of a chat has shown.
    const request = w.client.request.bind(w.client)
    let release!: () => void
    const released = new Promise<void>((resolve) => {
      release = resolve
    })
    w.client.request = (async (...args: Parameters<typeof request>) => {
      const message = args[0]
      if (message.type === "session.open" && !message.chat_id && message.cwd === "/work/gone") await released
      return request(...args)
    }) as typeof w.client.request
    const opens = w.server.received.filter((m) => m.type === "session.open").length
    w.server.ui({ kind: "action", name: "clear_screen" })
    w.server.ui({ kind: "action", name: "open_chat", arg: "chat-1" })
    await waitFor(() => w!.app.session?.chat_id === "chat-1", "the chat")
    release()
    await waitFor(() => hasText(w!.app, "could not start a new chat"), "the failure")
    expect(w.app.session?.chat_id).toBe("chat-1")
    const open = w.server.received.filter((m) => m.type === "session.open").slice(opens)
    expect(open.map((m) => (m as { cwd: string }).cwd)).toEqual(["/work/demo", "/work/gone"])
  } finally {
    background.close()
  }
})
