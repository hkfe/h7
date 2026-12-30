// How many subagents' logs are followed (src/connection/sdk/agent_logs.ts).

import type { LogBatchEvent, Mark } from "@h7/client"
import { Signal } from "@h7/client"
import { expect, test } from "bun:test"

import { AgentLogs, MOST_LOGS } from "../src/connection/sdk/agent_logs"
import { waitFor } from "./helpers"

test("the one touched longest ago is let go, and goes on from where it was, also when nothing new came", async () => {
  const open = new Map<string, { from: Mark | undefined; live: () => void }>()
  const client = {
    log: (thread: string, from?: Mark) => {
      const batches = new Signal<LogBatchEvent>()
      const head = { thread, seq: 7n } as unknown as Mark
      open.set(thread, { from, live: () => batches.fire({ entries: [], reset: false, live: true, head }) })
      return { batches, failed: new Signal<Error>(), head, close: () => void open.delete(thread) }
    },
  }
  const logs = new AgentLogs(client as never, () => {})
  const names = Array.from({ length: MOST_LOGS + 2 }, (_, i) => `t/agent/${i}`)
  const read: string[] = []
  for (const name of names) logs.touch(name, () => read.push(name))
  // All that are followed are still being read: the others wait.
  expect(open.size).toBe(MOST_LOGS)
  for (const { live } of [...open.values()]) live()
  for (const { live } of [...open.values()]) live()
  expect([open.size, read.length, open.has(names[2]!)]).toEqual([MOST_LOGS, names.length, true])
  expect(open.has(names[0]!)).toBe(false)
  logs.touch(names[0]!)
  expect(open.get(names[0]!)?.from?.seq).toBe(7n)
  // The gateway says nothing of these, as they have nothing new: they do not keep the others out.
  for (const name of names) logs.touch(name)
  await waitFor(() => names.slice(-3).every((name) => open.has(name)), "the last ones")
  expect(open.size).toBe(MOST_LOGS)
  logs.leave("t")
  expect(open.size).toBe(0)
})
