// The mock server's rules for the bundled plugins' views and commands: the
// table of the core (src-tauri/src/gate/floats.rs, gate/settings.rs), so
// that a test of the page does not pass by asking for what the app refuses.

import { expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { KNOWN } from "../src/state/surfaces"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { ViewEventKind } from "../src/protocol"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"
import { wtRule } from "./mock_views"

async function world() {
  // Each dialog is far from the last: the core's pause after a no is not tested here.
  let time = 0
  const mock = new MockServer({ now: () => (time += 60_000) })
  mock.thread({ session_id: "one", chat_id: "c1", title: "One" }, [{ kind: "user", text: "hello" }])
  const client = await Client.connect(mock.open)
  await client.request({ type: "sessions.list" })
  await client.request({ type: "session.open", session_id: "one", cwd: "/work/demo" })
  const run = (name: string, args = "") => client.request({ type: "command.run", session_id: "one", cwd: "/work/demo", name, args })
  const opens = async (name: string, view: string) => {
    await run(name)
    await waitFor(() => mock.opened().includes(view), view)
  }
  /** `passes`, or why not. */
  const may = (view: string, node: number[], event: ViewEventKind, value?: unknown) =>
    client.request({ type: "view.event", view: `${view}#w1#float`, node, event, value, rev: 99 }).then(
      () => "passes",
      (error: Error) => error.message,
    )
  return { mock, client, run, opens, may }
}

test("the usage screen takes its tabs, its rows and three keys", async () => {
  const { opens, may } = await world()
  await opens("usage", "usage/usage")
  const view = "usage/usage"
  for (const key of ["tab", "r", "enter"]) expect(await may(view, [], "key", key)).toBe("passes")
  expect(await may(view, [], "key", "x")).toContain("this key")
  expect(await may(view, [1], "select", "thread")).toBe("passes")
  expect(await may(view, [1], "select", "none")).toContain("may not")
  expect(await may(view, [1, 0], "select", "one")).toBe("passes")
  expect(await may(view, [1, 0], "activate", "one")).toContain("may not")
})

test("a name is one short line", async () => {
  const { opens, may } = await world()
  await opens("rename", "chats/rename")
  expect(await may("chats/rename", [], "change", "a\nb")).toContain("may not")
  expect(await may("chats/rename", [], "change", "é".repeat(513))).toContain("may not")
  expect(await may("chats/rename", [], "change", "Rows")).toBe("passes")
})

test("the agents: by id only, and Enter is asked", async () => {
  const { mock, opens, may } = await world()
  await opens("backend", "backend/pick")
  mock.confirm = () => "no"
  expect(await may("backend/pick", [], "key", "2")).toContain("this key")
  expect(await may("backend/pick", [1], "select", "codex")).toBe("passes")
  expect(await may("backend/pick", [], "key", "enter")).toStartWith("declined")
  expect(mock.asked.map(({ yes }) => yes)).toEqual(["Switch"])
})

test("no other command of these passes", async () => {
  const { mock, run } = await world()
  const why = (name: string, args: string) => run(name, args).then(() => "passes", (error: Error) => error.message)
  expect(await why("wt", "")).toBe("passes")
  expect(mock.asked.length).toBe(0)
  expect(await why("wt", "rm fix/rows")).toBe("passes")
  expect(mock.asked.at(-1)).toMatchObject({ yes: "Remove", text: expect.stringContaining("fix/rows") })
  expect(await why("wt", "rm --force")).not.toBe("passes")
  expect(await why("wt", "move a b")).not.toBe("passes")
  expect(await why("backend", "codex --new")).not.toBe("passes")
})

test("a task is shown whole, and needs a thread", () => {
  const thread = { id: "one", title: "One", folder: "/work/demo" }
  expect(wtRule("new fix/rows look at the rows", thread)).toMatchObject({ yes: "Make", text: expect.stringContaining("look at the rows") })
  expect(wtRule("new fix/rows", undefined)).toMatchObject({ code: "forbidden" })
  for (const bad of ["new", "new ..", "new a.lock", "rm", "rm a b", "prune now"]) expect(wtRule(bad, thread)).toMatchObject({ code: "forbidden" })
})

test("the page and the core know the same views", () => {
  const rust = readFileSync(join(import.meta.dir, "../src-tauri/src/gate/floats.rs"), "utf8")
  const table = /fn rule_of\([\s\S]*?\n}/.exec(rust)![0]
  const core = [...table.matchAll(/\("([\w/]+)", "(\w+)"\) =>/g)].map(([, view, kind]) => `${view} ${kind}`).filter((one) => !one.startsWith("models/"))
  expect(core.sort()).toEqual(Object.entries(KNOWN).map(([view, { kind }]) => `${view} ${kind}`).sort())
})
