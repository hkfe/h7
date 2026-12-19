// AgentTranscripts on its own: what happens to live events held while a
// subagent's whole transcript is fetched, for each way the fetch can end.

import { expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { type AgentEvent, AgentTranscripts } from "../src/state/agents"

const live = (index: number, text: string): AgentEvent => ({ kind: "agent_event", agent_id: "a9", index, event: { kind: "text", text } })
const text = (text: string): Event => ({ kind: "text", text })
const texts = (t: AgentTranscripts) => t.of("a9").items.flatMap((i) => (i.kind === "assistant" ? [i.text] : []))

test("a held event the reply already has is skipped; one at the reply's next index is shown after it", () => {
  const t = new AgentTranscripts(() => "/work")
  const done = t.fetching("a9")
  t.add(live(0, "In the reply."), undefined)
  t.add(live(1, "Only live."), undefined)
  expect(texts(t)).toEqual([])
  expect(done({ events: [text("In the reply.")], next: 1 })).toBe(true)
  expect(texts(t)).toEqual(["In the reply.", "Only live."])
  expect(t.isComplete("a9")).toBe(true)
})

test("a failed fetch shows the held events and lets the agent be fetched again", () => {
  const t = new AgentTranscripts(() => "/work")
  const first = t.fetching("a9")
  t.add(live(3, "Live."), undefined)
  expect(first()).toBe(true)
  expect(t.isComplete("a9")).toBe(false)
  expect(texts(t)).toEqual(["Live."])
  const second = t.fetching("a9")
  t.add(live(4, "Held again."), undefined)
  expect(second({ events: [text("One."), text("Two."), text("Three."), text("Live.")], next: 4 })).toBe(true)
  expect(texts(t)).toEqual(["One.", "Two.", "Three.", "Live.", "Held again."])
  expect(t.isComplete("a9")).toBe(true)
})

// The held entry went before the reply was applied: a throw lost the held
// events, and the failure's call returned false, so no error showed and
// the agent stayed marked whole.
test("a reply that throws keeps the held events for the failure's call", () => {
  const t = new AgentTranscripts(() => "/work")
  const done = t.fetching("a9")
  t.add(live(2, "Held."), undefined)
  expect(() => done({ events: [null as unknown as Event], next: 2 })).toThrow()
  expect(done()).toBe(true)
  expect(texts(t)).toEqual(["Held."])
  expect(t.isComplete("a9")).toBe(false)
})

test("a reply to a fetch a later one overtook changes nothing", () => {
  const t = new AgentTranscripts(() => "/work")
  const first = t.fetching("a9")
  const second = t.fetching("a9")
  expect(first({ events: [text("Old.")], next: 1 })).toBe(false)
  expect(texts(t)).toEqual([])
  expect(second({ events: [text("New.")], next: 1 })).toBe(true)
  expect(texts(t)).toEqual(["New."])
})
