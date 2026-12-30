// Subagents, those of subagents and a workflow, on the real server, from
// what `claude` prints.

import { expect } from "bun:test"

import { says, turn } from "./robot"
import { scenario } from "./scenario"

type Json = Record<string, unknown>
let ids = 0

/** A call of `tool`, by the subagent `parent` when there is one. */
const calls = (id: string, tool: string, input: Json, parent?: string): Json => ({
  type: "assistant",
  parent_tool_use_id: parent ?? null,
  message: { id: `c${++ids}`, role: "assistant", content: [{ type: "tool_use", id, name: tool, input }] },
  session_id: "chat",
})
const comes = (id: string, output: string, parent?: string): Json => ({
  type: "user",
  parent_tool_use_id: parent ?? null,
  message: { role: "user", content: [{ type: "tool_result", tool_use_id: id, content: output }] },
  session_id: "chat",
})

scenario("a swarm in a swarm and a workflow show at the right while they work, and each opens in the chat's place", async (world) => {
  const folder = world.folder(
    "shop",
    turn(
      calls("flow", "Workflow", { description: "review the files", script: "export const meta = { name: 'review-files', description: 'Review' }" }),
      comes("flow", "Workflow launched in background. Task ID: w1\nSummary: Review"),
      calls("lead", "Agent", { description: "lead the move", prompt: "Split the move." }),
      calls("inner", "Agent", { description: "write the tests", prompt: "Test every call." }, "lead"),
      calls("run", "Bash", { command: "cargo test" }, "inner"),
      comes("run", "ok", "inner"),
      comes("inner", "All tests are there.", "lead"),
      comes("lead", "The move is split."),
      says("The review runs."),
    ),
    turn(
      { type: "system", subtype: "task_notification", task_id: "w1", tool_use_id: "flow", status: "completed", summary: "Two files reviewed", session_id: "chat" },
      says("The review is over."),
    ),
  )
  await world.thread(folder, "Move the shop")
  const app = await world.open({ width: 1300, height: 800 })
  await app.opens("Move the shop")
  await app.sends("go")
  await app.sees("The review runs.")
  // The workflow is one agent, without those it starts.
  await app.click("subagents", ".swarm-name")
  await app.sees("Main agent")
  // The one that a subagent started.
  await app.click("Finished", ".swarm-section")
  await app.click("", ".swarm-fold[aria-expanded='false']")
  await app.click("write the tests", ".swarm-name")
  await app.sees("Test every call.")
  await app.sees("Task from lead the move")
  await app.click("Main agent", ".swarm-name")
  await app.sees("The review runs.")
  await app.sends("and?")
  await app.sees("The review is over.")
  await app.sees("3 finished")
  expect(await app.count('.swarm [data-mark="working"]')).toBe(0)
})
