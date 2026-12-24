import { expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import {
  CANDIDATES,
  candidates,
  endOnSignals,
  endPlayground,
  enterPlayground,
  handlerPath,
  killStarted,
  NO_PYTHON,
  once,
  parsePlayground,
  playOpensWindow,
  repoTool,
  runPlugin,
  serverArgs,
} from "../src/plugin"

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
  expect(handlerPath({}, "/nowhere/h7")).toMatch(/tools[\\/]h7pkg$/)
  expect(handlerPath({ H7_PKG: "/nowhere" }, "/nowhere/h7")).toMatch(/tools[\\/]h7pkg$/)
  expect(NO_PYTHON).toContain("python.org")
})

test("the compiled h7 never looks for the tools in the folder it was built from", () => {
  expect(repoTool("h7pkg", "/$bunfs/root")).toBeUndefined()
  expect(repoTool("h7up", "B:\\~BUN\\root")).toBeUndefined()
  expect(repoTool("h7up", "B:/~BUN/root")).toBeUndefined()
  expect(repoTool("h7pkg", join("/work", "h7", "clients", "tui", "src"))).toBe(join("/work", "h7", "tools", "h7pkg"))
})

test("h7-server runs `new`, `check`, `tools`, `install`, `update` and `reset-defaults`, without Python or h7pkg", () => {
  expect(serverArgs(["new", "demo", "--with", "ui"])).toEqual(["plugin", "new", "demo", "--with", "ui"])
  expect(serverArgs(["check", "--fix", "a", "b"])).toEqual(["plugin", "check", "--fix", "a", "b"])
  expect(serverArgs(["check"])).toEqual(["plugin", "check"])
  expect(serverArgs(["tools", "--offline", "dir"])).toEqual(["plugin", "tools", "--offline", "dir"])
  expect(serverArgs(["tools"])).toEqual(["plugin", "tools"])
  expect(serverArgs(["reset-defaults", "git"])).toEqual(["seed", "--reset", "git"])
  expect(serverArgs(["reset-defaults"])).toEqual(["seed", "--reset"])
  // Install and update read the signed index, with its signatures checked.
  expect(serverArgs(["install", "x", "--yes"])).toEqual(["plugin", "install", "x", "--yes"])
  expect(serverArgs(["update"])).toEqual(["plugin", "update"])
  expect(serverArgs(["remove", "x"])).toBeUndefined()
  expect(serverArgs(["test"])).toBeUndefined()
  expect(serverArgs([])).toBeUndefined()
  expect(serverArgs(["dev", "./hello", "--once"])).toEqual(["plugin", "dev", "./hello", "--once"])
  expect(serverArgs(["pack", "./hello", "--json"])).toEqual(["plugin", "pack", "./hello", "--json"])
  expect(serverArgs(["publish", "--dry-run"])).toEqual(["plugin", "publish", "--dry-run"])
  // The install prompt for what an install left out asks on this terminal.
  expect(serverArgs(["consent", "discord", "--yes"])).toEqual(["plugin", "consent", "discord", "--yes"])
  // `play` opens a window (main.tsx), unless it only lists the scenarios.
  expect(serverArgs(["play", "./hello"])).toBeUndefined()
  expect(serverArgs(["play", "--list"])).toEqual(["plugin", "play", "--list"])

  // No Python on PATH: `check` and `tools` still go to h7-server, here a missing one.
  const missing = join(tmpdir(), "h7-no-such-server")
  const written: string[] = []
  const write = process.stderr.write
  process.stderr.write = ((text: string) => {
    written.push(text)
    return true
  }) as typeof process.stderr.write
  try {
    expect(runPlugin(["check"], { H7_SERVER: missing, PATH: "" })).toBe(1)
    expect(runPlugin(["tools", "--offline", "dir"], { H7_SERVER: missing, PATH: "" })).toBe(1)
  } finally {
    process.stderr.write = write
  }
  const said = written.join("")
  expect(said.startsWith(`h7: cannot run h7-server (${missing}): `)).toBe(true)
  expect(said.endsWith(" (set H7_SERVER)\n")).toBe(true)
})

// A bare H7_SERVER name is looked up on PATH, as at a normal start.
test.skipIf(process.platform === "win32")("plugin tools finds a bare H7_SERVER on PATH", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-plugin-path-"))
  try {
    const seen = join(dir, "args")
    writeFileSync(join(dir, "h7-fake-server"), `#!/bin/sh\necho "$@" > "${seen}"\nexit 7\n`, { mode: 0o755 })
    expect(runPlugin(["tools", "--offline", "x"], { H7_SERVER: "h7-fake-server", PATH: dir })).toBe(7)
    expect(readFileSync(seen, "utf8")).toBe("plugin tools --offline x\n")
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

// A real executable (bun compiles one) gets the arguments as h7 passes them:
// on Windows too, where no shell runs, a path with a space stays one
// argument, and h7-server gets h7's H7_HOME.
test("plugin tools passes h7-server its arguments whole", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7 plugin args "))
  try {
    const script = join(dir, "fake.js")
    writeFileSync(
      script,
      'require("node:fs").writeFileSync(process.env.H7_ARGS_OUT, JSON.stringify({ argv: process.argv, home: process.env.H7_HOME }))\nprocess.exit(7)\n',
    )
    const exe = join(dir, process.platform === "win32" ? "fake server.exe" : "fake server")
    // Without the flag it would read this folder's bunfig.toml (its preload) when run here.
    const build = ["build", "--compile", "--no-compile-autoload-bunfig", script, "--outfile", exe]
    const built = spawnSync(process.execPath, build, { windowsHide: true })
    expect(built.status).toBe(0)
    const home = join(dir, "home")
    const offline = join(dir, "offline dir")
    const out = join(dir, "args.json")
    const env = { H7_SERVER: exe, H7_HOME: home, H7_ARGS_OUT: out, PATH: process.env.PATH }
    expect(runPlugin(["tools", "--offline", offline], env)).toBe(7)
    const seen = JSON.parse(readFileSync(out, "utf8")) as { argv: string[]; home: string }
    expect(seen.argv.slice(-4)).toEqual(["plugin", "tools", "--offline", offline])
    expect(seen.home).toBe(home)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}, 120_000)

test("h7 plugin play opens a window on the playground h7-server made", () => {
  expect(playOpensWindow([])).toBe(true)
  expect(playOpensWindow(["./hello", "--scenario", "long"])).toBe(true)
  expect(playOpensWindow(["--list"])).toBe(false)
  expect(playOpensWindow(["./hello", "--record"])).toBe(false)
  const made = { home: "/t/p/home", folder: "/t/p/chat", root: "/t/p", claude: "/t/p/claude", plugin: "/c/hello", scenario: "tools" }
  const line = JSON.stringify(made)
  const ground = { root: "/t/p", home: "/t/p/home", folder: "/t/p/chat", claude: "/t/p/claude" }
  expect(parsePlayground(`${line}\n  check: ok\n`)).toEqual(ground)
  expect(parsePlayground("not json")).toBeUndefined()
  expect(parsePlayground(JSON.stringify({ home: "/h" }))).toBeUndefined()
  // No Claude config folder: the window would read the user's own chats.
  expect(parsePlayground(JSON.stringify({ ...made, claude: undefined }))).toBeUndefined()
})

// The window read the user's ~/.claude, and a crash was recorded in the
// playground, deleted right after.
test("a playground has its own Claude config folder; a crash is still recorded in the user's home", () => {
  const ground = { root: "/t/p", home: "/t/p/home", folder: "/t/p/chat", claude: "/t/p/claude" }
  const env: NodeJS.ProcessEnv = { H7_HOME: "/u/.h7", CLAUDE_CONFIG_DIR: "/u/.claude" }
  expect(enterPlayground(ground, env)).toBe("/u/.h7")
  expect(env).toEqual({ H7_HOME: "/t/p/home", CLAUDE_CONFIG_DIR: "/t/p/claude" })
})

test("a playground is deleted only once its server is gone, and one that stays is said", async () => {
  const ground = { root: "/tmp/h7-play-1", home: "/tmp/h7-play-1/home", folder: "/tmp/h7-play-1/chat", claude: "/tmp/h7-play-1/claude" }
  const steps: string[] = []
  let up = 3
  let locked = 2
  const said: string[] = []
  const end = {
    stop: async () => {
      steps.push("stop")
      return { code: 0, text: "" }
    },
    listening: async () => up-- > 0,
    kill: async () => void steps.push("kill"),
    remove: () => {
      steps.push(up > 0 ? "remove while up" : "remove")
      if (locked-- > 0) throw new Error("EBUSY")
    },
    sleep: async () => {},
    say: (text: string) => void said.push(text),
  }
  await endPlayground(ground, end)
  expect(steps).toEqual(["stop", "kill", "remove", "remove", "remove"])
  expect(said).toEqual([])
  // Never deletable: the user is told where it is left.
  locked = Number.POSITIVE_INFINITY
  await endPlayground(ground, end, 400)
  expect(said).toEqual(["h7: could not delete the playground at /tmp/h7-play-1: EBUSY"])
})

// Ctrl+C while the server started: it did not listen yet, so it heard no
// stop, made the home again once the folder was gone, and ran on hidden.
test("a server that never listened is ended before the playground is deleted", async () => {
  const ground = { root: "/t/p", home: "/t/p/home", folder: "/t/p/chat", claude: "/t/p/claude" }
  const steps: string[] = []
  let running = true
  const started = {
    exited: () => (running ? undefined : "it was stopped (SIGTERM)"),
    kill: () => {
      steps.push("kill")
      running = false
    },
  }
  await endPlayground(ground, {
    stop: async () => ({ code: 0, text: "h7-server is not running" }),
    listening: async () => false,
    kill: () => killStarted(started, async () => {}),
    remove: () => void steps.push(running ? "remove while running" : "remove"),
    sleep: async () => {},
    say: () => {},
  })
  expect(steps).toEqual(["kill", "remove"])
})

test("only a started server that still runs is killed, and it is waited for", async () => {
  let kills = 0
  let left = 3
  const slow = { exited: () => (left > 0 ? undefined : "gone"), kill: () => void kills++ }
  const slept: number[] = []
  await killStarted(slow, async (ms) => void (slept.push(ms), left--))
  expect(kills).toBe(1)
  expect(slept.length).toBe(3)
  // Gone already, or never started: nothing to do.
  await killStarted({ exited: () => "it exited with code 0", kill: () => void kills++ }, async () => {})
  await killStarted(undefined, async () => {})
  expect(kills).toBe(1)
  // One that never goes is given up on after the wait.
  await killStarted({ exited: () => undefined, kill: () => {} }, async () => {}, 200)
})

test("a playground ends once, from whichever way h7 leaves first", async () => {
  let ends = 0
  let finish = () => {}
  const end = once(
    () =>
      new Promise<void>((done) => {
        ends++
        finish = done
      }),
  )
  // The window closing and a crash at the same time: one end, both wait for it.
  const first = end()
  const second = end()
  finish()
  await Promise.all([first, second])
  await end()
  expect(ends).toBe(1)
})

test("a hangup, Ctrl+C or a kill ends the playground before h7 exits", async () => {
  const handlers = new Map<string, () => void>()
  const steps: string[] = []
  let exited: (code: number) => void = () => {}
  endOnSignals(
    async () => {
      steps.push("end")
      throw new Error("EBUSY")
    },
    (signal, handler) => void handlers.set(signal, handler),
    (code) => {
      steps.push(`exit ${code}`)
      exited(code)
    },
  )
  expect([...handlers.keys()].sort()).toEqual(["SIGHUP", "SIGINT", "SIGTERM"])
  const code = new Promise<number>((done) => (exited = done))
  handlers.get("SIGHUP")?.()
  expect(await code).toBe(129)
  // A failed end still exits.
  expect(steps).toEqual(["end", "exit 129"])
})
