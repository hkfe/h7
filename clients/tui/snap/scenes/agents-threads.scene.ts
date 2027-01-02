// ctrl+b (0.5's agents plugin, built in on 0.6): every thread under its
// folder, this window's first, the one that needs you next, a running
// subagent under its thread and the finished ones folded.
import { ctrl } from "../../src/input/key"
import type { Scene } from "../scene"
import { BASE, CWD, HOME, NODE, THREAD } from "../world"

const thread = (n: number) => `${NODE}/thread/${n}`

export default {
  name: "agents-threads",
  size: [100, 24],
  async play(s) {
    const set = (t: string, props: Record<string, string | bigint>) => {
      for (const [k, v] of Object.entries(props)) s.set(t, "Thread", k, v)
    }
    set(THREAD, { title: "Fix the token expiry check", status: "running", cwd: CWD, updated_ms: BigInt(BASE - 60_000) })
    set(thread(2), { title: "Add rate limiting to the login route", status: "waiting", cwd: CWD, updated_ms: BigInt(BASE - 7_200_000) })
    set(thread(3), { title: "Why do billing webhooks retry?", status: "idle", cwd: `${HOME}/work/billing`, backend: "codex", updated_ms: BigInt(BASE - 600_000) })
    set(thread(4), { title: "Move the session store to Redis", status: "dormant", cwd: CWD, updated_ms: BigInt(BASE - 259_200_000) })
    // Busy and needs you are the server's (Thread.busy, needs_you).
    s.set(THREAD, "Thread", "busy", true)
    s.set(thread(2), "Thread", "busy", true)
    s.set(thread(2), "Thread", "needs_you", true)
    const agent = (id: string, name: string, status: string) => {
      s.set(`${THREAD}/agent/${id}`, "Agent", "name", name)
      s.set(`${THREAD}/agent/${id}`, "Agent", "status", status)
    }
    agent("a1", "audit the token checks", "running")
    agent("a2", "find every exp compare", "done")
    await s.until(() => s.app.bindings.some((b) => b.key === "ctrl+b"), "ctrl+b")
    await s.until(() => s.app.agents.size === 2, "the agents")
    s.press(ctrl("b"))
    await s.until(() => s.app.screens.has("h7:threads"), "the threads list")
  },
} satisfies Scene
