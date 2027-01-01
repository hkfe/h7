import { expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { create } from "@bufbuild/protobuf"
import { H7Error } from "@h7/client"
import { ErrorClass, ProblemSchema } from "@h7/client/pb/h7/svc/problems_pb"

import type { Request, UiMessage } from "../src/connection/port"
import { ServerError } from "../src/connection/port"
import { toServerError } from "../src/connection/sdk/errors"
import { exitStatus } from "../src/exit"
import { CANDIDATES, candidates, handlerPath, NO_PYTHON, notIn06, PLUGIN_USAGE, type PluginLink, repoTool, runPlugin } from "../src/plugin"

function touch(path: string) {
  mkdirSync(join(path, ".."), { recursive: true })
  writeFileSync(path, "")
}

test("Python is looked for as h7-server does: py -3, python3, python, WindowsApps aliases last", () => {
  expect(CANDIDATES).toEqual([
    ["py", ["-3"]],
    ["python3", []],
    ["python", []],
  ])
  const temp = mkdtempSync(join(tmpdir(), "h7-plugin-"))
  try {
    const exe = process.platform === "win32" ? ".exe" : ""
    const store = join(temp, "Microsoft", "WindowsApps")
    const a = join(temp, "a")
    const b = join(temp, "b")
    touch(join(store, `python3${exe}`))
    touch(join(a, `python${exe}`))
    touch(join(b, `py${exe}`))
    touch(join(b, `python${exe}`))
    const sep = process.platform === "win32" ? ";" : ":"
    expect(candidates([store, a, b].join(sep))).toEqual([
      { program: join(b, `py${exe}`), args: ["-3"] },
      { program: join(a, `python${exe}`), args: [] },
      { program: join(store, `python3${exe}`), args: [] },
    ])
    expect(candidates(undefined)).toEqual([])
    // Store Python or the install manager alone: its aliases are used.
    touch(join(store, `python${exe}`))
    expect(candidates(store)).toEqual([
      { program: join(store, `python3${exe}`), args: [] },
      { program: join(store, `python${exe}`), args: [] },
    ])
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
})

test("the handler is found in the repo during development, or by H7_PKG", () => {
  expect(handlerPath({}, "/nowhere/h7")).toMatch(/packaging[\\/]h7pkg$/)
  expect(handlerPath({ H7_PKG: "/nowhere" }, "/nowhere/h7")).toMatch(/packaging[\\/]h7pkg$/)
  expect(NO_PYTHON).toContain("python.org")
})

test("the compiled h7 never looks for the tools in the folder it was built from", () => {
  expect(repoTool("h7pkg", "/$bunfs/root")).toBeUndefined()
  expect(repoTool("h7up", "B:\\~BUN\\root")).toBeUndefined()
  expect(repoTool("h7up", "B:/~BUN/root")).toBeUndefined()
  expect(repoTool("h7pkg", join("/work", "h7", "clients", "tui", "src"))).toBe(join("/work", "h7", "packaging", "h7pkg"))
})

/**
 * A fake link to the server: `/plugin` answers what `say` gives for its
 * arguments, after it has drawn the ui pieces `asks` gives; `ui.reply`
 * answers are recorded.
 */
function fakeLink(script: {
  say?: (args: string) => string
  asks?: UiMessage[]
  fail?: ServerError
  unhandled?: boolean
}) {
  const requests: Request[] = []
  let ui: (m: UiMessage) => void = () => {}
  let closed = false
  const replied: Promise<void>[] = []
  const link: PluginLink = {
    async request(r) {
      requests.push(r)
      if (r.type === "ui.reply") return {}
      if (r.type !== "command.run") throw new Error(`unexpected ${r.type}`)
      if (script.fail) throw script.fail
      for (const m of script.asks ?? []) ui(m)
      // The asked question is answered before the command ends, as the server waits for it.
      await Promise.all(replied)
      await Bun.sleep(0)
      if (script.unhandled) return { handled: false }
      const text = script.say?.(r.args) ?? ""
      if (text) ui({ type: "ui", ui_id: "h7:reply:1", piece: { kind: "reply", text, tone: "normal" } } as UiMessage)
      return { handled: true }
    },
    onUi(fn) {
      ui = fn
    },
    close() {
      closed = true
    },
  }
  return { link, requests, closed: () => closed }
}

function io() {
  const out: string[] = []
  const err: string[] = []
  return { out, err, deps: { out: (t: string) => void out.push(t), err: (t: string) => void err.push(t) } }
}

test("list, install, update, pin, unpin, rollback, remove, reload, log and health run /plugin on the server and print what it says", async () => {
  for (const argv of [["list"], ["install", "git", "1.2.0"], ["update"], ["pin", "git"], ["pin", "git", "1.2.0"], ["unpin", "git"], ["rollback", "git"], ["remove", "git"], ["reload", "git"], ["log", "git", "20"], ["health"], ["health", "git"]]) {
    const { link, requests, closed } = fakeLink({ say: (args) => `ran ${args}` })
    const { out, err, deps } = io()
    expect(await runPlugin(argv, { H7_HOME: "/h" }, { ...deps, open: async () => link })).toBe(0)
    expect(requests).toEqual([{ type: "command.run", cwd: process.cwd(), name: "plugin", args: argv.join(" ") }] as Request[])
    expect(out).toEqual([`ran ${argv.join(" ")}`])
    expect(err).toEqual([])
    expect(closed()).toBe(true)
  }
})

test("an install's question is asked on this terminal and the answer goes to the server", async () => {
  const prompt = "h7://you/laptop/svc/plugins/prompt/7"
  const ask = { type: "ui", ui_id: prompt, piece: { kind: "pick", title: "Install git 1.2.0?", options: [{ label: "yes" }, { label: "no" }] } } as unknown as UiMessage
  // A thread's own prompt is the window's, not this command's.
  const other = { type: "ui", ui_id: "h7://you/laptop/thread/1/prompt/2", piece: { kind: "pick", title: "Run ls?", options: [{ label: "yes" }] } } as unknown as UiMessage
  const { link, requests } = fakeLink({ asks: [other, ask], say: () => "installed git 1.2.0" })
  const asked: [string, string[]][] = []
  const { out, deps } = io()
  const code = await runPlugin(["install", "git"], { H7_HOME: "/h" }, {
    ...deps,
    open: async () => link,
    ask: async (question, options) => {
      asked.push([question, options])
      return 0
    },
  })
  expect(code).toBe(0)
  expect(asked).toEqual([["Install git 1.2.0?", ["yes", "no"]]])
  await Bun.sleep(0)
  expect(requests.filter((r) => r.type === "ui.reply")).toEqual([{ type: "ui.reply", ui_id: prompt, value: 0 }])
  expect(out).toEqual(["installed git 1.2.0"])
})

test("a refused /plugin, a server without it and no server at all exit with their status and say why", async () => {
  // A coded failure exits with its class's status (error codes spec 16); an uncoded one with 1.
  const rows: { script?: Parameters<typeof fakeLink>[0]; openFails?: unknown; said: string; status: number }[] = [
    {
      script: { fail: new ServerError("not_found", "no plugin named nope", false, undefined, { code: "h7/plugin_not_found" }) },
      said: "h7: no plugin named nope [h7/plugin_not_found]",
      status: exitStatus("h7/plugin_not_found"),
    },
    {
      // A plugin's code is in no CODES table: its class comes from the Problem.
      script: { fail: toServerError(new H7Error("git-sync/push_denied", "git-sync may not push", { problem: create(ProblemSchema, { class: ErrorClass.GRANT }) })) },
      said: "h7: git-sync may not push [git-sync/push_denied]",
      status: 4,
    },
    { script: { unhandled: true }, said: "h7: this h7-server has no /plugin command", status: 1 },
    { script: { fail: new ServerError("unavailable", "closed", false, undefined, { code: "h7/sdk_closed" }) }, said: "h7: the link to h7-server closed", status: 6 },
    { openFails: new Error("no server"), said: "h7: cannot reach h7-server: no server", status: 1 },
    { openFails: H7Error.sdk("h7/sdk_handshake", "no answer"), said: "h7: cannot reach h7-server: ", status: 6 },
  ]
  for (const row of rows) {
    const { link } = fakeLink(row.script ?? {})
    const { err, deps } = io()
    const open = row.openFails
      ? async () => {
          throw row.openFails
        }
      : async () => link
    expect(await runPlugin(["remove", "nope"], { H7_HOME: "/h" }, { ...deps, open })).toBe(row.status)
    expect(err.join("\n")).toStartWith(row.said)
  }
})

test("0.5 commands H7 0.6.0 lacks say what replaces them; help prints the usage", async () => {
  for (const verb of ["tools", "play", "consent", "migrate"]) {
    const { err, deps } = io()
    let opened = false
    const open = async () => {
      opened = true
      return fakeLink({}).link
    }
    expect(await runPlugin([verb, "x"], { H7_HOME: "/h" }, { ...deps, open })).toBe(1)
    expect(err).toEqual([notIn06(verb)])
    expect(err[0]).toContain("not in H7 0.6.0: ")
    expect(opened).toBe(false)
  }
  for (const argv of [[], ["help"], ["--help"]]) {
    const { out, deps } = io()
    expect(await runPlugin(argv, { H7_HOME: "/h" }, deps)).toBe(0)
    expect(out).toEqual([PLUGIN_USAGE])
  }
})

test("plugin test runs h7-server plugin test on this terminal, with no server, and exits with its code", async () => {
  for (const code of [0, 1]) {
    const { deps } = io()
    const runs: [string, string[], string | undefined][] = []
    let opened = false
    const open = async () => {
      opened = true
      return fakeLink({}).link
    }
    const run = (program: string, args: string[], env: NodeJS.ProcessEnv) => {
      runs.push([program, args, env.H7_HOME])
      return code
    }
    const env = { H7_HOME: "/h", H7_SERVER: "/bin/h7-server" }
    expect(await runPlugin(["test", "plugins/usage", "-k", "usage >"], env, { ...deps, open, run })).toBe(code)
    expect(runs).toEqual([["/bin/h7-server", ["plugin", "test", "plugins/usage", "-k", "usage >"], "/h"]])
    expect(opened).toBe(false)
  }
})

test("plugin test says how to point at h7-server when it cannot run it", async () => {
  const { err, deps } = io()
  const run = () => {
    throw new Error("spawnSync /nowhere/h7-server ENOENT")
  }
  // h7/client_spawn_failed is class setup: exit 5 (error codes spec 16).
  expect(await runPlugin(["test"], { H7_HOME: "/h", H7_SERVER: "/nowhere/h7-server" }, { ...deps, run })).toBe(5)
  expect(err.join("\n")).toContain("set H7_SERVER")
  expect(err.join("\n")).toContain(": h7/client_spawn_failed")
})

test("the authoring commands run h7-server plugin on this terminal, and reset-defaults runs defaults --reset", async () => {
  const rows: [string[], string[]][] = [
    [["new", "hello", "--dir", "p"], ["plugin", "new", "hello", "--dir", "p"]],
    [["check", "a", "b"], ["plugin", "check", "a", "b"]],
    [["types", "a"], ["plugin", "types", "a"]],
    [["dry-run", "a", "--json"], ["plugin", "dry-run", "a", "--json"]],
    [["pack", "a", "--out", "o"], ["plugin", "pack", "a", "--out", "o"]],
    [["publish", "a", "--dry-run"], ["plugin", "publish", "a", "--dry-run"]],
    [["defaults", "--json"], ["plugin", "defaults", "--json"]],
    [["reset-defaults", "motion"], ["plugin", "defaults", "--reset", "motion"]],
  ]
  for (const [argv, want] of rows) {
    const { deps } = io()
    const runs: [string, string[]][] = []
    let opened = false
    const open = async () => {
      opened = true
      return fakeLink({}).link
    }
    const run = (program: string, args: string[]) => {
      runs.push([program, args])
      return 3
    }
    const env = { H7_HOME: "/h", H7_SERVER: "/bin/h7-server" }
    expect(await runPlugin(argv, env, { ...deps, open, run })).toBe(3)
    expect(runs).toEqual([["/bin/h7-server", want]])
    expect(opened).toBe(false)
  }
})

test("search with no Python says h7/client_no_python and exits with its class's status", async () => {
  const { err, deps } = io()
  expect(await runPlugin(["search", "git"], { H7_HOME: "/h" }, { ...deps, findPython: () => undefined })).toBe(5)
  expect(err[0]).toEndWith(": h7/client_no_python")
  expect(err[0]).toContain("python.org")
})
