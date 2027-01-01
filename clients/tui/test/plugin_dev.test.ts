import { expect, test } from "bun:test"
import { resolve } from "node:path"

import { ServerError } from "../src/connection/port"
import { exitStatus } from "../src/exit"
import { runPlugin } from "../src/plugin"
import { type DevLine, type DevLink, type DevPlugin, parseDev, parseFork, runDev, runFork, stateLine } from "../src/plugin_dev"

/**
 * A fake server for one dev folder: `states` and `logs` are what each read
 * gives, one entry per poll (the last one repeats), and calls are recorded.
 */
function fakeDev(script: { name?: string; already?: boolean; states: (DevPlugin | undefined)[]; logs?: DevLine[][]; addFails?: ServerError; infoFails?: ServerError }) {
  const calls: string[] = []
  let polls = 0
  let closed = false
  const at = <T>(list: T[], i: number): T => list[Math.min(i, list.length - 1)]!
  const link: DevLink = {
    async add(dir) {
      calls.push(`add ${dir}`)
      if (script.addFails) throw script.addFails
      return { name: script.name ?? "hello", added: !script.already }
    },
    async remove(dir) {
      calls.push(`remove ${dir}`)
    },
    async info(name) {
      calls.push(`info ${name}`)
      if (script.infoFails) throw script.infoFails
      return at(script.states, polls)
    },
    async log(name) {
      calls.push(`log ${name}`)
      return script.logs ? at(script.logs, polls) : []
    },
    close() {
      closed = true
    },
  }
  return {
    link,
    calls,
    closed: () => closed,
    /** Counts a poll; the test's sleep calls it. */
    tick: () => void polls++,
    polls: () => polls,
  }
}

const running: DevPlugin = { status: "running", code: "", message: "", next: "" }
const broken: DevPlugin = { status: "broken", code: "h7/manifest_invalid", message: "plugin.toml: version is missing", next: "fix plugin.toml, then /plugin reload" }
const stopped: DevPlugin = { status: "stopped", code: "h7/plugin_error", message: "init.luau:3: boom", next: "it restarts in 30 s" }

function io() {
  const out: string[] = []
  const err: string[] = []
  return { out, err, out_: (t: string) => void out.push(t), err_: (t: string) => void err.push(t) }
}

/** Runs `h7 plugin dev` against `fake` for `rounds` polls, then presses Ctrl+C. */
async function run(fake: ReturnType<typeof fakeDev>, rounds: number, argv: string[] = ["plugins/hello"]) {
  const { out, err, out_, err_ } = io()
  let press: () => void = () => {}
  const stopped = () => new Promise<void>((r) => (press = r))
  const sleep = async () => {
    fake.tick()
    if (fake.polls() >= rounds) press()
    await Bun.sleep(0)
  }
  const code = await runDev(argv, { env: { H7_HOME: "/h" }, cwd: "/work", out: out_, err: err_, open: async () => fake.link, stopped, sleep })
  return { code, out, err }
}

test("the folder is resolved against the working folder, and only one is taken", () => {
  expect(parseDev([], "/work")).toEqual({ dir: resolve("/work", ".") })
  expect(parseDev(["plugins/hello"], "/work")).toEqual({ dir: resolve("/work", "plugins/hello") })
  expect(parseDev(["a", "b"], "/work")).toEqual({ error: "h7 plugin dev takes one folder\nusage: h7 plugin dev [dir]" })
  expect(parseDev(["--watch"], "/work")).toEqual({ error: "h7 plugin dev has no --watch\nusage: h7 plugin dev [dir]" })
})

test("the command adds the folder, prints each new state and log line once, and takes the folder out on Ctrl+C", async () => {
  const fake = fakeDev({
    states: [running, running, broken, running],
    logs: [
      [{ at: "1", level: "info", text: "loaded from the dev folder /work/plugins/hello" }],
      [
        { at: "1", level: "info", text: "loaded from the dev folder /work/plugins/hello" },
        { at: "2", level: "info", text: "hi" },
      ],
      [{ at: "3", level: "error", text: "check: error h7/manifest_invalid: version is missing" }],
      [{ at: "4", level: "info", text: "a file changed in /work/plugins/hello: reloading" }],
    ],
  })
  const dir = resolve("/work", "plugins/hello")
  const { code, out, err } = await run(fake, 4)
  expect(code).toBe(0)
  expect(err).toEqual([])
  expect(out).toEqual([
    `h7: hello runs from ${dir}; each save reloads it. Ctrl+C stops it and takes the folder out.`,
    "hello: running",
    `hello info loaded from the dev folder /work/plugins/hello`,
    "hello info hi",
    stateLine("hello", broken),
    "hello error check: error h7/manifest_invalid: version is missing",
    "hello: running",
    "hello info a file changed in /work/plugins/hello: reloading",
    `h7: took ${dir} out; hello no longer runs from it.`,
  ])
  expect(fake.calls[0]).toBe(`add ${dir}`)
  expect(fake.calls.at(-1)).toBe(`remove ${dir}`)
  expect(fake.closed()).toBe(true)
})

test("the trust card prints when it changes, not on every poll", async () => {
  const card = {
    name: "hello",
    version: "1.0.0",
    canDo: [],
    network: [],
    programs: [],
    outsideSandbox: [],
    hooks: [],
    tools: [],
    jobs: [],
    since: "",
    adds: [],
    drops: [],
    authors: [],
    verified: false,
    scan: "",
    quality: "",
    worksWith: [],
    commit: "",
    attestation: "",
    labels: ["sandboxed", "dev"],
  }
  const wider = { ...card, network: ["api.example.com"] }
  const fake = fakeDev({ states: [{ ...running, card }, { ...running, card }, { ...running, card: wider }] })
  const { code, out } = await run(fake, 3)
  expect(code).toBe(0)
  expect(out.slice(1, 4)).toEqual([
    "hello: running",
    "Trust card: hello 1.0.0\nLabels  sandboxed, dev",
    "Trust card: hello 1.0.0\nNetwork  api.example.com\nLabels   sandboxed, dev",
  ])
})

test("a stopped plugin's log is still shown (the real link reads it with peek, which never revives it)", async () => {
  const fake = fakeDev({ states: [stopped], logs: [[{ at: "1", level: "error", text: "init.luau:3: boom" }]] })
  const { code, out } = await run(fake, 3)
  expect(code).toBe(0)
  expect(out).toContain("hello: stopped: init.luau:3: boom [h7/plugin_error]\n  next: it restarts in 30 s")
  expect(out).toContain("hello error init.luau:3: boom")
})

test("a plugin that is not listed has no log to read", async () => {
  const fake = fakeDev({ states: [undefined] })
  const { code, out } = await run(fake, 2)
  expect(code).toBe(0)
  expect(out).toContain("hello: not listed")
  expect(fake.calls.filter((c) => c.startsWith("log"))).toEqual([])
})

test("a folder that was already loaded is watched, and Ctrl+C leaves it loaded", async () => {
  const fake = fakeDev({ states: [running], already: true })
  const dir = resolve("/work", "plugins/hello")
  const { code, out, err } = await run(fake, 2)
  expect(code).toBe(0)
  expect(err).toEqual([])
  expect(out[0]).toContain("already runs from")
  expect(out).toContain("hello: running")
  expect(out.at(-1)).toBe(`h7: ${dir} stays loaded; this command did not add it.`)
  expect(fake.calls.some((c) => c.startsWith("remove"))).toBe(false)
  expect(fake.closed()).toBe(true)
})

test("a folder the server refuses exits with its code's status and adds nothing", async () => {
  const refused = new ServerError("bad_request", "/work/x cannot be a dev folder: it is not a folder", false, undefined, { code: "h7/bad_argument" })
  const fake = fakeDev({ states: [running], addFails: refused })
  const { code, err } = await run(fake, 1, ["x"])
  expect(code).toBe(exitStatus("h7/bad_argument"))
  expect(err[0]).toContain("[h7/bad_argument]")
  expect(fake.calls.some((c) => c.startsWith("remove"))).toBe(false)
  expect(fake.closed()).toBe(true)
})

test("a caller without plugins:dev is told the Warden's refusal", async () => {
  const refused = new ServerError("forbidden", "the grant lacks plugins:dev", false, undefined, { code: "h7/tool_not_granted" })
  const fake = fakeDev({ states: [running], addFails: refused })
  const { code, err } = await run(fake, 1)
  expect(code).toBe(exitStatus("h7/tool_not_granted"))
  expect(err[0]).toContain("plugins:dev")
})

test("a link that closes mid-watch ends the command with its status", async () => {
  const closed = new ServerError("unavailable", "closed", false, undefined, { code: "h7/sdk_closed" })
  const fake = fakeDev({ states: [running], infoFails: closed })
  const { code, err } = await run(fake, 5)
  expect(code).toBe(exitStatus("h7/sdk_closed"))
  expect(err[0]).toContain("the link to h7-server closed")
})

test("h7 plugin dev runs the dev command, and a bad word is a usage error", async () => {
  const { out, err, out_, err_ } = io()
  expect(await runPlugin(["dev", "a", "b"], { H7_HOME: "/h" }, { out: out_, err: err_ })).toBe(2)
  expect(err).toEqual(["h7 plugin dev takes one folder\nusage: h7 plugin dev [dir]"])
  const fake = fakeDev({ states: [running] })
  const stopped = async () => {}
  expect(await runPlugin(["dev"], { H7_HOME: "/h" }, { out: out_, err: err_, dev: { open: async () => fake.link, stopped, cwd: "/work" } })).toBe(0)
  expect(fake.calls).toEqual([`add ${resolve("/work", ".")}`, `remove ${resolve("/work", ".")}`])
  expect(out.at(-1)).toContain("no longer runs from it")
})

test("fork takes an installed plugin's name and a folder, ./<name> by default", () => {
  expect(parseFork(["git"], "/work")).toEqual({ name: "git", dir: resolve("/work", "git") })
  expect(parseFork(["git", "forks/git"], "/work")).toEqual({ name: "git", dir: resolve("/work", "forks/git") })
  expect(parseFork([], "/work")).toEqual({ error: "h7 plugin fork takes the name of an installed plugin\nusage: h7 plugin fork <name> [dir]" })
  expect(parseFork(["a", "b", "c"], "/work")).toEqual({ error: "h7 plugin fork takes a name and one folder\nusage: h7 plugin fork <name> [dir]" })
  expect(parseFork(["a", "--json"], "/work")).toEqual({ error: "h7 plugin fork has no --json\nusage: h7 plugin fork <name> [dir]" })
})

test("fork copies the installed build, then runs the folder as dev does and takes it out on Ctrl+C", async () => {
  const fake = fakeDev({ states: [running] })
  const copies: string[][] = []
  const copy = (name: string, dir: string, home: string) => {
    copies.push([name, dir, home])
    return 0
  }
  const { out, err, out_, err_ } = io()
  const stopped = async () => {}
  const code = await runFork(["hello", "forks/hello"], { env: { H7_HOME: "/h" }, cwd: "/work", out: out_, err: err_, open: async () => fake.link, stopped, copy })
  const dir = resolve("/work", "forks/hello")
  expect(code).toBe(0)
  expect(err).toEqual([])
  expect(copies).toEqual([["hello", dir, "/h"]])
  expect(fake.calls[0]).toBe(`add ${dir}`)
  expect(fake.calls.at(-1)).toBe(`remove ${dir}`)
  expect(out.at(-1)).toBe(`h7: took ${dir} out; hello no longer runs from it.`)
})

test("a fork h7-server cannot make exits with its code and loads nothing", async () => {
  const fake = fakeDev({ states: [running] })
  let opened = false
  const open = async () => {
    opened = true
    return fake.link
  }
  const { err_, out_ } = io()
  const code = await runFork(["nope"], { env: { H7_HOME: "/h" }, cwd: "/work", out: out_, err: err_, open, stopped: async () => {}, copy: () => 4 })
  expect(code).toBe(4)
  expect(opened).toBe(false)
  expect(fake.calls).toEqual([])
})

test("h7 plugin fork runs h7-server plugin fork with the home, then the dev loop", async () => {
  const fake = fakeDev({ states: [running] })
  const runs: [string, string[], string | undefined][] = []
  const run = (program: string, args: string[], env: NodeJS.ProcessEnv) => {
    runs.push([program, args, env.H7_HOME])
    return 0
  }
  const { out_, err_, err } = io()
  const env = { H7_HOME: "/h", H7_SERVER: "/bin/h7-server" }
  const code = await runPlugin(["fork", "hello"], env, { out: out_, err: err_, run, dev: { open: async () => fake.link, stopped: async () => {}, cwd: "/work" } })
  const dir = resolve("/work", "hello")
  expect(code).toBe(0)
  expect(err).toEqual([])
  expect(runs).toEqual([["/bin/h7-server", ["plugin", "fork", "hello", dir, "--home", "/h"], "/h"]])
  expect(fake.calls).toEqual([`add ${dir}`, `remove ${dir}`])
  expect(await runPlugin(["fork"], env, { out: out_, err: err_, run })).toBe(2)
  expect(runs.length).toBe(1)
})
