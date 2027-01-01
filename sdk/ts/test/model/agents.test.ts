import { afterEach, expect, test } from "bun:test"

import { AgentsModel } from "@h7/client"

import { closeAll, fixture, replay, setup, T1 } from "./support"

afterEach(closeAll)

test("agents keep the server's order and end with the server's ended_ms", async () => {
  const { gw, c } = await setup()
  const agents = new AgentsModel(c, T1)
  await agents.ready
  const seen: Record<string, unknown> = {}
  await replay(gw, fixture("agents"), (mark) => {
    seen[mark] = agents.tree().map((a) => ({ name: a.name, ordinal: a.ordinal, state: a.state, ended: a.ended, endedMs: a.endedMs, sub: a.agents.map((s) => s.name) }))
  })
  expect(seen).toEqual({
    running: [
      { name: "explore", ordinal: 1, state: "running", ended: false, endedMs: undefined, sub: ["grep"] },
      { name: "test", ordinal: 2, state: "running", ended: false, endedMs: undefined, sub: [] },
    ],
    ended: [
      { name: "explore", ordinal: 1, state: "done", ended: true, endedMs: 5000, sub: ["grep"] },
      { name: "test", ordinal: 2, state: "running", ended: false, endedMs: undefined, sub: [] },
    ],
  })
  const x = agents.get(`${T1}/agent/x`)!
  expect(x).toMatchObject({ kind: "task", action: "Read src/lib.rs", tools: 2, startedMs: 1000, result: "found 3 callers" })
  expect(agents.get(`${T1}/agent/x/agent/z`)?.name).toBe("grep")
})

test("an older server's agents are numbered by start time and read their old status", async () => {
  const { gw, c } = await setup()
  const agents = new AgentsModel(c, T1)
  await agents.ready
  await replay(gw, fixture("old_server"))
  expect(agents.tree().map((a) => [a.name, a.ordinal, a.state, a.ended])).toEqual([
    ["review", 1, "done", false],
    ["explore", 2, "running", false],
    // idle is gone: unknown, with no warning.
    ["plan", 3, "unknown", false],
  ])
  expect(agents.warnings.current()).toEqual([])
})
