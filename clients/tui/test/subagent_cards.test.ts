// The live card under a running subagent's Task row (0.5's agents plugin card, built in).

import { expect, test } from "bun:test"

import type { Agent } from "../src/model"
import { subagentCard } from "../src/ui/subagent_cards"
import { plain } from "../src/view/text"

const agent = (more: Partial<Agent> = {}): Agent => ({
  id: "t1",
  n: 2,
  name: "audit",
  kind: "Explore",
  state: "running",
  started_at: 1_000,
  tools: 12,
  tokens: 4100,
  todos: [],
  ...more,
})

const card = (a: Agent) => subagentCard(a, 60, 66_000, "⠋").map((l) => plain(l))

test("a running subagent's card says who, for how long, what it is doing and what it spent", () => {
  const lines = card(agent({ action: "Reading src/lexer.rs", todos: [{ content: "a", status: "completed" }, { content: "b", status: "pending" }] }))
  expect(lines[0]).toMatch(/^╭─ agent 2 · audit ─+ ⠋ running 1:05 ─╮$/)
  expect(lines[1]).toContain("Reading src/lexer.rs")
  expect(lines[2]).toContain("12 tools · 4.1k tokens · todos ▰▱ 1/2")
})

test("a subagent that waits on you says so", () => {
  expect(card(agent({ state: "waiting" }))[0]).toContain("waiting on you")
})

test("with no action or tool count yet, the card says it is working and what it spent", () => {
  const lines = card(agent({ tools: 0, tokens: 900 }))
  expect(lines[1]).toContain("working")
  expect(lines[2]).toMatch(/│ 900 tokens\s+│/)
})
