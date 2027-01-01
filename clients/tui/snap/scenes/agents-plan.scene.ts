// ctrl+t (0.5's agents plugin, built in on 0.6): the thread's todos from
// Claude's TodoWrite, each subagent under the todo it took.
import { ctrl } from "../../src/input/key"
import type { Scene } from "../scene"
import { ASK, THREAD } from "../world"

const todos = [
  { content: "Find where the expiry is checked", status: "completed", activeForm: "Finding where the expiry is checked" },
  { content: "Audit every exp compare", status: "in_progress", activeForm: "Auditing every exp compare" },
  { content: "Run the auth tests", status: "pending", activeForm: "Running the auth tests" },
]

export default {
  name: "agents-plan",
  size: [100, 24],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "status", "running")
    s.set(THREAD, "Thread", "busy", true)
    s.say({ kind: "user", text: ASK }, { kind: "tool_call", id: "t1", name: "TodoWrite", input: { todos } }, { kind: "tool_result", id: "t1", output: "Todos updated", is_error: false })
    await s.until(() => s.app.transcript.items.some((i) => i.kind === "tool"), "the todos")
    await s.until(() => s.app.bindings.some((b) => b.key === "ctrl+t"), "ctrl+t")
    // An agent that starts now takes the todo in progress.
    s.set(`${THREAD}/agent/a1`, "Agent", "name", "audit the token checks")
    s.set(`${THREAD}/agent/a1`, "Agent", "status", "running")
    await s.until(() => s.app.agents.size === 1, "the agent")
    s.press(ctrl("t"))
    await s.until(() => s.app.popups.has("h7:plan"), "the plan")
  },
} satisfies Scene
