// The threads list (ctrl+b) and the plan (ctrl+t): 0.5's agents plugin,
// built into the TUI on 0.6 over the state tree.

import { afterEach, expect, test } from "bun:test"
import { FakeGateway } from "@h7/client/testing"

import type { UiMessage } from "../src/connection/port"
import { orderThreads, PLAN_VIEW, THREADS_VIEW, type ThreadInfo } from "../src/connection/sdk/agents"
import { byFolder, folderLabel } from "../src/state/folders"
import { SdkServer, todosOf } from "../src/connection/sdk/server"
import type { Row } from "../src/model"
import { ctrl } from "../src/input/key"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, NODE, say, sdkWorld, T1 } from "./sdk_fakes"

const closers: (() => void)[] = []
afterEach(() => {
  for (const c of closers.splice(0)) c()
})

const T2 = `${NODE}/thread/2`
const T3 = `${NODE}/thread/3`

const info = (address: string, more: Partial<ThreadInfo> = {}): ThreadInfo => ({ address, title: address.slice(-1), status: "idle", backend: "claude", cwd: "/w", sinceMs: 0, windows: 0, ...more })

test("the order: this window's thread, the ones that need you (oldest wait first), the rest by last activity, the dormant", () => {
  const all = [
    info("d", { status: "dormant", sinceMs: 9 }),
    info("a", { sinceMs: 5 }),
    info("w2", { status: "waiting", sinceMs: 4 }),
    info("here", { sinceMs: 1 }),
    info("b", { sinceMs: 7 }),
    info("w1", { status: "waiting", sinceMs: 2 }),
    // Waiting, but a window shows it: it does not need you here.
    info("seen", { status: "waiting", sinceMs: 3, windows: 1 }),
  ]
  expect(orderThreads(all, "here").map((t) => t.address)).toEqual(["here", "w1", "w2", "b", "a", "seen", "d"])
})

test("threads group by folder, each folder where its first thread is", () => {
  const list = [info("1", { cwd: "/b" }), info("2", { cwd: "/a" }), info("3", { cwd: "/b/" })]
  expect(byFolder(list, (t) => t.cwd).map((g) => [g.folder, g.items.map((t) => t.address)])).toEqual([
    ["/b", ["1", "3"]],
    ["/a", ["2"]],
  ])
})

test("a folder heading is ~ under the home folder, in any case and separator", () => {
  expect(folderLabel("C:\\Users\\me\\h7", "C:\\Users\\Me")).toBe("~/h7")
  expect(folderLabel("/srv/h7", "/home/me")).toBe("/srv/h7")
  expect(folderLabel("", "/home/me")).toBe("no folder")
})

test("a TodoWrite call gives the todos; another tool gives none", () => {
  const todos = [
    { content: "Read", status: "completed" },
    { content: "Fix", status: "in_progress", activeForm: "Fixing" },
  ]
  expect(todosOf({ kind: "tool_call", id: "1", name: "TodoWrite", input: { todos } })).toEqual([
    { content: "Read", status: "completed" },
    { content: "Fix", status: "in_progress", active_form: "Fixing" },
  ])
  expect(todosOf({ kind: "tool_call", id: "2", name: "Bash", input: { todos } })).toBeUndefined()
})

/** An SdkServer with T1 open (in /w), T2 waiting in /w, T3 in /v, and one running and one finished agent on T1. */
async function setup() {
  const gw = await FakeGateway.create(NODE)
  const thread = (t: string, props: Record<string, string | number>) => {
    for (const [k, v] of Object.entries(props)) gw.set(t, "Thread", k, v, t)
  }
  thread(T1, { title: "parser", status: "running", cwd: "/w", updated_ms: 10 })
  thread(T2, { title: "docs", status: "waiting", cwd: "/w", updated_ms: 5 })
  thread(T3, { title: "api", status: "idle", cwd: "/v", backend: "codex", updated_ms: 7 })
  gw.set(`${T1}/agent/a1`, "Agent", "name", "audit", T1)
  gw.set(`${T1}/agent/a1`, "Agent", "status", "running", T1)
  gw.set(`${T1}/agent/a2`, "Agent", "name", "lint", T1)
  gw.set(`${T1}/agent/a2`, "Agent", "status", "done", T1)
  const client = await fakeClient(gw)
  const calls: string[] = []
  const ports = fakePorts(calls)
  ports.backends = async () => [
    { id: "claude", name: "Claude Code" },
    { id: "codex", name: "Codex" },
  ]
  const server = new SdkServer(client, ports, decoders, { home: "/home/me" })
  closers.push(() => server.close())
  const ui: UiMessage[] = []
  server.onUi((m) => ui.push(m))
  await server.request({ type: "session.open", session_id: T1, cwd: "/w" })
  const key = (k: string, view?: string, row?: string) =>
    server.request({ type: "ui.key", cwd: "/w", key: k, columns: 100, rows: 30, ...(view ? { view } : {}), ...(row ? { row } : {}) })
  const last = (view: string) => {
    const m = ui.findLast((u) => (u.piece.kind === "list" && u.piece.key === view) || (u.piece.kind === "close" && u.piece.key === view))
    return m?.piece.kind === "list" ? m.piece : undefined
  }
  const names = (rows: Row[]) => rows.map((r) => `${r.heading ? "# " : ""}${"  ".repeat(r.depth ?? 0)}${(r.cells.name as { text: string }[]).map((s) => s.text).join("")}`)
  return { gw, server, ui, key, last, names }
}

test("the window binds ctrl+b and ctrl+t when a thread opens", async () => {
  const w = await setup()
  const keys = w.ui.find((m) => m.piece.kind === "keys")
  expect(keys?.piece.kind === "keys" && keys.piece.bindings.map((b) => b.key)).toEqual(["ctrl+b", "ctrl+t"])
})

test("ctrl+b lists every thread under its folder, live subagents under their thread, finished ones folded", async () => {
  const w = await setup()
  await w.key("ctrl+b")
  const list = w.last(THREADS_VIEW)!
  expect(w.names(list.rows)).toEqual(["# /w", "parser", "  audit", "  1 done", "docs", "# /v", "api"])
  // It opens on the thread that needs you.
  const first = w.ui.find((m) => m.piece.kind === "list")!.piece
  expect(first.kind === "list" && first.selected).toBe(`t|${T2}`)
  // Another agent than Claude Code says which, once the names are read.
  await waitFor(() => JSON.stringify(w.last(THREADS_VIEW)!.rows.find((r) => r.id === `t|${T3}`)!.cells.now).includes("Codex · "), "the agent's name")
})

test("enter on the folded row unfolds the finished subagents", async () => {
  const w = await setup()
  await w.key("ctrl+b")
  await w.key("enter", THREADS_VIEW, `f|${T1}`)
  expect(w.names(w.last(THREADS_VIEW)!.rows)).toContain("    lint")
})

test("enter on a thread closes the list and goes to it", async () => {
  const w = await setup()
  await w.key("ctrl+b")
  await w.key("enter", THREADS_VIEW, `t|${T2}`)
  expect(w.ui.slice(-2).map((m) => m.piece)).toEqual([
    { kind: "close", key: THREADS_VIEW },
    { kind: "action", name: "open_session", arg: T2 },
  ])
})

test("enter on a subagent opens its transcript, and esc there comes back to the list", async () => {
  const w = await setup()
  await w.key("ctrl+b")
  await w.key("enter", THREADS_VIEW, `a|${T1}|a1`)
  expect(w.ui.at(-1)!.piece).toEqual({ kind: "action", name: "open_agent", arg: "a1", session_id: T1, back: THREADS_VIEW })
  // The window sends the view it came from as a key.
  await w.key(THREADS_VIEW)
  expect(w.last(THREADS_VIEW)).toBeDefined()
})

test("the list follows the tree while open, and esc closes it", async () => {
  const w = await setup()
  await w.key("ctrl+b")
  w.gw.set(T3, "Thread", "title", "api v2", T3)
  await waitFor(() => w.names(w.last(THREADS_VIEW)?.rows ?? []).includes("api v2"), "the new title")
  await w.key("esc", THREADS_VIEW)
  expect(w.last(THREADS_VIEW)).toBeUndefined()
})

test("ctrl+t shows the thread's todos, each agent under the todo in progress when it started", async () => {
  const w = await setup()
  const todos = [
    { content: "Read the parser", status: "completed" },
    { content: "Fix the lexer", status: "in_progress", activeForm: "Fixing the lexer" },
    { content: "Write the changelog", status: "pending" },
  ]
  await w.key("ctrl+t")
  say(w.gw, { kind: "tool_call", id: "t1", name: "TodoWrite", input: { todos } }, T1)
  await waitFor(() => w.names(w.last(PLAN_VIEW)?.rows ?? []).includes("# Fixing the lexer"), "the todos")
  // An agent that starts now took "Fix the lexer".
  w.gw.set(`${T1}/agent/a3`, "Agent", "name", "fix test", T1)
  w.gw.set(`${T1}/agent/a3`, "Agent", "status", "running", T1)
  await waitFor(() => w.names(w.last(PLAN_VIEW)?.rows ?? []).includes("  fix test"), "the agent under its todo")
  const plan = w.last(PLAN_VIEW)!
  expect(w.names(plan.rows)).toEqual(["# Read the parser", "# Fixing the lexer", "  fix test", "# Write the changelog", "# other agents", "  audit", "  lint"])
  expect(plan.right).toBe("1/3 done")
})

test("opening a subagent reads its own log", async () => {
  const w = await setup()
  w.gw.append(`${T1}/agent/a1`, "thread.text", new TextEncoder().encode("found it"))
  const r = await w.server.request({ type: "session.agent", session_id: T1, agent_id: "a1" })
  expect(r.events).toEqual([{ kind: "text", text: "found it" }])
})

test("in the app, ctrl+b opens the threads list as a popup", async () => {
  const w = await sdkWorld()
  closers.push(() => w.close())
  await waitFor(() => w.app.bindings.some((b) => b.key === "ctrl+b"), "the bindings")
  w.app.key(ctrl("b"))
  await waitFor(() => w.app.popups.has(THREADS_VIEW), "the list")
})

test("an agent's action, tool count and start time come from its node", async () => {
  const w = await setup()
  const a1 = `${T1}/agent/a1`
  w.gw.set(a1, "Agent", "action", "Read src/lexer.rs", T1)
  w.gw.set(a1, "Agent", "tools", 12n, T1)
  w.gw.set(a1, "Agent", "started_ms", 1_000n, T1)
  await w.key("ctrl+b")
  await waitFor(() => JSON.stringify(w.last(THREADS_VIEW)?.rows).includes("Read src/lexer.rs"), "the action")
  const r = await w.server.request({ type: "session.agent", session_id: T1, agent_id: "a1" })
  expect([r.agent.tools, r.agent.started_at, r.agent.action]).toEqual([12, 1000, "Read src/lexer.rs"])
})
