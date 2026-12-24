import { expect, test } from "bun:test"

import type { Agent, Todo } from "../src/protocol"
import { taskList } from "../src/state/tasks"

const agent = (id: string, more: Partial<Agent> = {}): Agent => ({ id, n: 1, name: id, kind: "", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [], ...more })
const TODOS: Todo[] = [
  { content: "Read", status: "completed" },
  { content: "Fix", status: "in_progress", active_form: "Fixing" },
  { content: "Write", status: "pending" },
]

test("each subagent is under the todo it took, the others at the end", () => {
  const list = taskList(TODOS, [agent("a", { todo: "Fix" }), agent("b", { state: "done" }), agent("c", { todo: "gone" })])
  expect(list.rows.map((row) => (row.kind === "todo" ? `${row.status} ${row.text}` : row.key))).toEqual(["completed Read", "in_progress Fixing", "a:a", "pending Write", "others", "a:b", "a:c"])
  expect([list.done, list.all]).toEqual([1, 3])
})

test("two todos with the same words list a subagent once; no todos, no agents: no rows", () => {
  const twice = [TODOS[2]!, TODOS[2]!]
  expect(taskList(twice, [agent("a", { todo: "Write" })]).rows.map((row) => row.key)).toEqual(["todo:1", "a:a", "todo:2"])
  expect(taskList([], []).rows).toEqual([])
})
