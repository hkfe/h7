// The TUI's own `/` commands (0.5's models, backend and chats plugins):
// /model, /effort, /mode, /backend, /clear and /resume run in the window,
// before commands.run, over the thread calls and the catalog's lists.

import { afterEach, expect, test } from "bun:test"
import { modelSegment } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import type { UiMessage } from "../src/connection/port"
import { newThreadTitle, parseBackendArgs } from "../src/connection/sdk/builtins"
import { SdkServer } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, NODE, T1 } from "./sdk_fakes"

const closers: (() => void)[] = []
afterEach(() => {
  for (const c of closers.splice(0)) c()
})

const CATALOG = `${NODE}/catalog/main`
const CLAUDE = `${CATALOG}/provider/claude`
const EFFORT = {
  id: "effort",
  label: "Effort",
  kind: "choice",
  choices: ["low", "medium", "high"].map((v) => ({ value: v, label: v, help: "" })),
  enabled: true,
  source: "provider:claude",
}

/** An SdkServer whose catalog lists Claude's opus and sonnet (each with efforts), T1 on sonnet. */
async function setup(ports?: (p: Ports) => void) {
  const gw = await FakeGateway.create(NODE)
  gw.set(T1, "Thread", "title", "fix the parser", T1)
  gw.set(T1, "Thread", "backend", "claude", T1)
  gw.set(CATALOG, "Catalog", "commands", [])
  gw.set(CLAUDE, "Provider", "label", "Claude Code")
  gw.set(CLAUDE, "Provider", "enabled", true)
  for (const [id, label] of [
    ["claude-opus-5", "opus"],
    ["claude-sonnet-5", "sonnet"],
  ]) {
    const at = `${CLAUDE}/model/${modelSegment(id!)}`
    gw.set(at, "Model", "id", id!)
    gw.set(at, "Model", "label", label!)
    gw.set(at, "Model", "options", [EFFORT])
  }
  const selection = `${T1}/selection/current`
  gw.set(selection, "Selection", "provider", "claude")
  gw.set(selection, "Selection", "model", "claude-sonnet-5")
  const client = await fakeClient(gw)
  const calls: string[] = []
  const p = fakePorts(calls)
  ports?.(p)
  const server = new SdkServer(client, p, decoders)
  closers.push(() => server.close())
  const ui: UiMessage[] = []
  server.onUi((m) => ui.push(m))
  await server.ready()
  await waitFor(() => server.catalog.effortOptions(T1).length > 0, "the catalog")
  const run = (line: string) => {
    const [, name, args] = /^\/(\S+)\s*(.*)$/.exec(line)!
    return server.request({ type: "command.run", session_id: T1, cwd: "/work", name: name!, args: args! })
  }
  /** The toasts and actions the commands put on the window. */
  const said = () => ui.map((m) => (m.piece.kind === "action" ? `${m.piece.name}${m.piece.arg ? ` ${m.piece.arg}` : ""}` : m.piece.kind))
  return { gw, server, calls, ui, run, said }
}

test.each([
  ["/model", "actions.pick_model"],
  ["/effort", "actions.pick_effort"],
  ["/mode", "actions.pick_mode"],
  ["/clear", "clear_screen"],
  ["/resume", "resume"],
])("%s alone asks the window for %s and calls nothing", async (line, action) => {
  const w = await setup()
  expect(await w.run(line)).toEqual({ handled: true })
  expect(w.said()).toEqual([action])
  expect(w.calls).toEqual([])
})

const select = (req: Record<string, unknown>) => `select ${T1} ${JSON.stringify({ thread: T1, ...req })}`

test("/model with a model and an effort sets both through catalog.select, by the catalog's ids", async () => {
  const w = await setup()
  await w.run("/model Opus high")
  expect(w.calls).toEqual([select({ provider: "claude", model: "claude-opus-5", options: { effort: "high" } })])
})

test("/model with an effort the model does not list sets nothing and names the efforts", async () => {
  const w = await setup()
  await w.run("/model opus extreme")
  expect(w.calls).toEqual([])
  expect(w.said()).toEqual(["toast effort is one of low, medium, high, not extreme"])
})

test("a model the catalog does not list goes as typed", async () => {
  const w = await setup()
  await w.run("/model claude-opus-5-1[1m]")
  expect(w.calls).toEqual([`model ${T1} claude-opus-5-1[1m]`])
})

test("/effort is checked against the current model's choices", async () => {
  const w = await setup()
  await w.run("/effort LOW")
  await w.run("/effort huge")
  expect(w.calls).toEqual([select({ options: { effort: "low" } })])
  expect(w.said().at(-1)).toBe("toast effort is one of low, medium, high, not huge")
})

test("/mode goes as typed when the catalog lists no modes", async () => {
  const w = await setup()
  await w.run("/mode plan")
  expect(w.calls).toEqual([`mode ${T1} plan`])
})

test("a refused set says the server's words", async () => {
  const w = await setup((p) => {
    p.select = async () => {
      throw new Error("the thread refused the model")
    }
    p.control = async () => {
      throw new Error("set_model is not served yet")
    }
  })
  await w.run("/model opus")
  await w.run("/model claude-opus-5-1[1m]")
  expect(w.said()).toEqual(["toast model: the thread refused the model", "toast model: set_model is not served yet"])
})

test("/backend to an agent the catalog lists goes through catalog.select", async () => {
  const w = await setup((p) => {
    p.backends = async () => [
      { id: "claude", name: "Claude Code" },
      { id: "codex", name: "Codex" },
    ]
  })
  const codex = `${CATALOG}/provider/codex`
  w.gw.set(codex, "Provider", "label", "Codex")
  w.gw.set(codex, "Provider", "enabled", true)
  w.gw.set(`${codex}/model/${modelSegment("gpt-6")}`, "Model", "id", "gpt-6")
  await waitFor(() => w.server.catalog.models({ provider: "codex" }).length > 0, "codex in the catalog")
  await w.run("/backend codex")
  expect(w.calls).toEqual([select({ provider: "codex", options: {} })])
})

test("/backend moves the thread to an agent that can take it over", async () => {
  const w = await setup((p) => {
    p.backends = async () => [
      { id: "claude", name: "Claude Code" },
      { id: "codex", name: "Codex" },
    ]
  })
  await w.run("/backend codex")
  expect(w.calls).toEqual([`swap ${T1} codex`])
})

test.each([
  ["/backend codex", "toast Codex is off: experimental: set enabled = true under [backends.codex] in config.toml"],
  ["/backend claude", "toast already on Claude Code"],
  ["/backend gemini", "toast backend: unknown 'gemini'; one of claude, codex"],
  ["/backend codex --now", "toast backend: unknown flag '--now'; use /backend [id] [--new], where --new opens a new, empty thread"],
])("%s changes nothing and says why", async (line, toast) => {
  const w = await setup()
  await w.run(line)
  expect(w.calls).toEqual([])
  expect(w.said()).toEqual([toast])
})

test("/backend to an agent that cannot take over a thread points to --new", async () => {
  const w = await setup((p) => {
    p.backends = async () => [
      { id: "claude", name: "Claude Code" },
      { id: "gemini", name: "Gemini" },
    ]
  })
  await w.run("/backend gemini")
  expect(w.calls).toEqual([])
  expect(w.said()).toEqual(["toast backend: Gemini cannot take over a thread, only Claude Code and Codex can. /backend gemini --new opens a new, empty thread"])
})

test("/backend --new opens a new thread on the agent in the folder, titled after this one, and shows it", async () => {
  const opened: string[] = []
  const w = await setup((p) => {
    p.backends = async () => [
      { id: "claude", name: "Claude Code" },
      { id: "gemini", name: "Gemini" },
    ]
    p.open = async (req) => {
      opened.push(`open ${req.cwd} ${req.backend} ${req.title}`)
      return { thread: `${NODE}/thread/2` }
    }
  })
  await w.run("/backend gemini --new")
  expect(opened).toEqual(["open /work gemini fix the parser · Gemini"])
  expect(w.said()[0]).toBe(`open_session ${NODE}/thread/2`)
})

test("/backend alone lists the agents, and a choice is what its row said", async () => {
  const w = await setup((p) => {
    p.backends = async () => [
      { id: "claude", name: "Claude Code" },
      { id: "codex", name: "Codex" },
      { id: "gemini", name: "Gemini" },
    ]
  })
  await w.run("/backend")
  const pick = w.ui.at(-1)!
  expect(pick.piece.kind).toBe("pick")
  if (pick.piece.kind !== "pick") return
  expect(pick.piece.options).toEqual([
    { label: "Claude Code", current: true },
    { label: "Codex", description: "takes over this thread, conversation and all" },
    { label: "Gemini", description: "opens a new, empty thread" },
  ])
  await w.server.request({ type: "ui.reply", ui_id: pick.ui_id, value: 1 })
  expect(w.calls).toEqual([`swap ${T1} codex`])
})

test("a name that is not the window's own goes to commands.run", async () => {
  const w = await setup((p) => {
    p.runCommand = async (req) => {
      w.calls.push(`run ${req.name} ${req.args}`)
      return { handled: false }
    }
  })
  expect(await w.run("/compact now")).toEqual({ handled: false })
  expect(w.calls).toEqual(["run compact now"])
})

test("the window lists its own commands for the menu", async () => {
  const w = await setup()
  expect(w.server.localCommands().map((c) => c.name)).toEqual(["clear", "resume", "model", "effort", "mode", "backend"])
})

test("a new thread's title drops the agent an earlier switch added", () => {
  const all = [
    { id: "claude", name: "Claude Code" },
    { id: "codex", name: "Codex" },
  ]
  expect(newThreadTitle("parser · Codex", "/w", all, all[0]!)).toBe("parser · Claude Code")
  expect(newThreadTitle("", "/work/h7/", all, all[1]!)).toBe("h7 · Codex")
})

test("/backend takes the flag before or after the agent, and a name with spaces", () => {
  expect(parseBackendArgs("--new codex")).toEqual({ wanted: "codex", new: true })
  expect(parseBackendArgs("Claude Code --new")).toEqual({ wanted: "Claude Code", new: true })
  expect(parseBackendArgs("-x")).toEqual({ wanted: "", new: false, bad: "-x" })
})
