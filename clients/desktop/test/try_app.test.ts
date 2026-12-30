// The trial run of a packed app (scripts/try_app.ts), with a stand-in for the
// app: what it is given, and what is said when it fails.

import { afterAll, afterEach, beforeEach, expect, setDefaultTimeout, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { answers, listens, serve, serversOf, stopServer } from "../scripts/server"
import { cleaned, trialHome, tryApp, type TryOptions } from "../scripts/try_app"

// Each starts processes, which takes a busy Windows machine seconds.
setDefaultTimeout(60_000)

const folder = mkdtempSync(join(tmpdir(), "h7-try-"))
afterAll(() => rmSync(folder, { recursive: true, force: true }))

const VARIABLES = ["FAKE_CLAUDE", "H7_SERVER", "H7_HOME"] as const
const before = Object.fromEntries(VARIABLES.map((name) => [name, process.env[name]]))
beforeEach(() => {
  process.env.FAKE_CLAUDE = process.execPath
  process.env.H7_SERVER = join(folder, "the user's server")
  process.env.H7_HOME = join(folder, "the user's home")
})
afterEach(() => {
  for (const [name, value] of Object.entries(before)) {
    if (value === undefined) delete process.env[name]
    else process.env[name] = value
  }
})

const APP = join(folder, "app.ts")
writeFileSync(
  APP,
  `import { spawn } from "node:child_process"
import { existsSync, mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { listens, pair, serve } from ${JSON.stringify(join(import.meta.dir, "../scripts/server.ts"))}
const { TRY_OUT, TRY_SAYS, TRY_CODE, TRY_SERVER, TRY_LISTENS, H7_HOME } = process.env
const home = H7_HOME!
writeFileSync(TRY_OUT!, JSON.stringify({ args: process.argv.slice(2), env: process.env }))
mkdirSync(join(home, "logs"), { recursive: true })
writeFileSync(join(home, "logs", "server.log"), "the log's end")
const start = async (command: string, ...args: string[]) => {
  spawn(command, [...args, ...serve(home)], { detached: true, stdio: "ignore", windowsHide: true }).unref()
  while (!(await listens(home))) await Bun.sleep(20)
}
if (TRY_SERVER) {
  await pair(TRY_SERVER, home)
  await start(TRY_SERVER)
}
if (TRY_LISTENS) await start(process.execPath, TRY_LISTENS)
console.log(TRY_SAYS)
process.exit(Number(TRY_CODE ?? 0))
`,
)

let runs = 0
/** Runs the stand-in; what it was given. */
async function tried(env: Record<string, string>, more: Partial<TryOptions> = {}) {
  const out = join(folder, `given-${++runs}`)
  const given = () => JSON.parse(readFileSync(out, "utf8")) as { args: string[]; env: Record<string, string> }
  let error: Error | undefined
  const said = await tryApp(APP, { version: "1.2.3", before: [process.execPath], env: { TRY_OUT: out, ...env }, ...more }).catch((e: Error) => void (error = e))
  return { said, error, ...given() }
}
const GOOD = "smoke: ok, h7-server 1.2.3, protocol 1"

test("the app gets --smoke and a home of its own, and no other server", async () => {
  let seen: string | undefined
  const { said, error, args, env } = await tried({ TRY_SAYS: GOOD }, {
    meanwhile: (home, its) => {
      expect(its.H7_HOME).toBe(home)
      seen = readFileSync(join(home, "config.toml"), "utf8")
    },
  })
  expect(error).toBeUndefined()
  expect(said).toBe(GOOD)
  expect(args).toEqual(["--smoke"])
  expect(env.H7_SERVER).toBeUndefined()
  const temp = dirname(env.H7_HOME!)
  expect(temp).toMatch(/h7p-[^\\/]+$/)
  for (const name of ["H7_LOCK_DIR", "CLAUDE_CONFIG_DIR", "CODEX_HOME"]) expect(dirname(env[name]!), name).toBe(temp)
  // It ran while the home was there, which is gone now.
  expect(seen).toBe(`[backends.claude]\nprogram = ${JSON.stringify(process.execPath)}\n`)
  expect(existsSync(temp)).toBe(false)
})

test("an app that fails, or speaks to another server, does not pass", async () => {
  const failed = await tried({ TRY_SAYS: GOOD, TRY_CODE: "1" })
  expect(failed.error?.message).toMatch(/--smoke failed \(1\):\nsmoke: ok[^]*server\.log ends:\nthe log's end/)
  expect(existsSync(dirname(failed.env.H7_HOME!))).toBe(false)
  const other = await tried({ TRY_SAYS: "smoke: ok, h7-server 1.2.30, protocol 1" })
  expect(other.error?.message).toContain("did not speak to h7-server 1.2.3:")
  expect((await tried({ TRY_SAYS: GOOD }, { meanwhile: () => Promise.reject(new Error("meanwhile")) })).error?.message).toBe("meanwhile")
})

test("without fake-claude nothing is run", () => {
  process.env.FAKE_CLAUDE = join(folder, "none")
  expect(() => trialHome(join(folder, "trial"))).toThrow("set FAKE_CLAUDE")
})

test("every cleanup runs, the last first, and the first error comes first", async () => {
  const ran: number[] = []
  const all = (body: () => string, second = () => {}) =>
    cleaned(async (later) => {
      later(() => void ran.push(1))
      later(second)
      later(() => void ran.push(3))
      return body()
    })
  const fail = (what: string) => () => {
    throw new Error(what)
  }
  expect(await all(() => "done")).toBe("done")
  expect(ran.splice(0)).toEqual([3, 1])
  await expect(all(fail("first"), fail("second"))).rejects.toThrow(/^first\nand while cleaning up: second$/)
  expect(ran.splice(0)).toEqual([3, 1])
  await expect(all(() => "done", fail("second"))).rejects.toThrow(/^second$/)
  expect(ran).toEqual([3, 1])
})

const lives = (pid: number) => {
  try {
    return process.kill(pid, 0)
  } catch {
    return false
  }
}

/** A stand-in for a server of `home`: `script`, with the server's arguments. */
const serving = (script: string, home: string) => Bun.spawn([process.execPath, script, ...serve(home)])

test("a server that no longer listens is waited for until it has ended", async () => {
  const home = join(folder, "ending")
  mkdirSync(home)
  const script = join(folder, "ends.ts")
  // It runs until it is told to end: Windows can take seconds to list the processes.
  const go = join(folder, "ends.go")
  writeFileSync(script, `import { existsSync } from "node:fs"\nwhile (!existsSync(${JSON.stringify(go)})) await Bun.sleep(20)\nawait Bun.sleep(300)`)
  const server = serving(script, home)
  expect(serversOf(home)).toEqual([server.pid])
  // Another home's is another's, also one whose path begins the same.
  expect(serversOf(join(folder, "end"))).toEqual([])
  writeFileSync(go, "")
  await stopServer(home)
  // Ended already: only this process has still to hear of it.
  expect(await Promise.race([server.exited, Bun.sleep(500)])).toBe(0)
})

test("a server that refuses to stop is ended, and does not hide what went wrong", async () => {
  // It listens, and answers every hello with nonsense.
  const script = join(folder, "refuses.ts")
  writeFileSync(
    script,
    `import { mkdirSync, writeFileSync } from "node:fs"
import { createServer } from "node:net"
import { join } from "node:path"
import { defaultEndpoint, ensureClientKey, pipePath } from ${JSON.stringify(join(import.meta.dir, "../node_modules/@h7/client/src/node/index.ts"))}
const home = process.argv[process.argv.indexOf("--home") + 1]!
mkdirSync(join(home, "run"), { recursive: true })
writeFileSync(join(home, "node.toml"), 'owner = "o"\\nnode = "n"\\n')
await ensureClientKey(home, "desktop")
createServer((socket) => {
  socket.on("error", () => {})
  socket.on("data", () => socket.write("pong"))
}).listen(pipePath(defaultEndpoint(home).slice(5)))
`,
  )
  const home = join(folder, "refuses")
  mkdirSync(home)
  const server = serving(script, home)
  while (!(await listens(home))) await Bun.sleep(20)
  await expect(stopServer(home, 300)).rejects.toThrow("did not stop: ")
  await server.exited
  expect(lives(server.pid)).toBe(false)

  // The whole run waits its 20 s for such a server.
  const { error, env } = await tried({ TRY_SAYS: "the reason", TRY_CODE: "1", TRY_LISTENS: script })
  expect(error?.message).toMatch(/--smoke failed \(1\):\nthe reason[^]*the log's end[^]*and while cleaning up: h7-server of .* did not stop/)
  expect(existsSync(dirname(env.H7_HOME!))).toBe(false)
})

// Needs a built h7-server and fake-claude, as test/server.e2e.test.ts does.
const SERVER = before.H7_SERVER
test.skipIf(!SERVER)("the server the app started is stopped again", async () => {
  process.env.FAKE_CLAUDE = join(dirname(SERVER!), `fake-claude${process.platform === "win32" ? ".exe" : ""}`)
  let pid = 0
  const { error, env } = await tried({ TRY_SAYS: GOOD, TRY_SERVER: SERVER! }, {
    meanwhile: async (home) => {
      expect(await answers(home)).toBe(true)
      pid = serversOf(home)[0]!
    },
  })
  expect(error).toBeUndefined()
  expect(pid).toBeGreaterThan(0)
  expect(lives(pid)).toBe(false)
  expect(existsSync(dirname(env.H7_HOME!))).toBe(false)
})

test("scripts/server.ts looks for the server of the home as the app names it, and fails when none runs", () => {
  const env = { ...process.env, H7_HOME: `${folder}/./none` }
  const done = spawnSync(process.execPath, [join(import.meta.dir, "../scripts/server.ts")], { env, encoding: "utf8" })
  expect(done.status).not.toBe(0)
  expect(done.stderr).toContain(`no h7-server listens for ${join(folder, "none")}`)
})
