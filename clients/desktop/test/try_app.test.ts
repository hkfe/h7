// The trial run of a packed app (scripts/try_app.ts), with a stand-in for the
// app: what it is given, and what is said when it fails.

import { afterAll, afterEach, beforeEach, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { answers, cleaned, stopServer, trialHome, tryApp, type TryOptions } from "../scripts/try_app"
import { serverAddress } from "./socket"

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
import { existsSync, writeFileSync } from "node:fs"
import { join } from "node:path"
const { TRY_OUT, TRY_SAYS, TRY_CODE, TRY_SERVER, TRY_LISTENS, H7_HOME } = process.env
writeFileSync(TRY_OUT!, JSON.stringify({ args: process.argv.slice(2), env: process.env }))
writeFileSync(join(H7_HOME!, "server.log"), "the log's end")
const start = (command: string, args: string[]) => {
  const child = spawn(command, args, { detached: true, stdio: "ignore", windowsHide: true })
  child.unref()
  return child.pid
}
if (TRY_SERVER) {
  start(TRY_SERVER, [])
  while (!existsSync(join(H7_HOME!, "run.state"))) await Bun.sleep(20)
}
if (TRY_LISTENS) {
  const pid = start(process.execPath, [TRY_LISTENS])
  while (!existsSync(join(H7_HOME!, "ready"))) await Bun.sleep(20)
  writeFileSync(join(H7_HOME!, "run.state"), \`running \${pid} 1\n\`)
}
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
const GOOD = "smoke: ok, h7-server 1.2.3, protocol 8"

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
  expect(seen).toBe(`claude = ${JSON.stringify(process.execPath)}\n`)
  expect(existsSync(temp)).toBe(false)
})

test("an app that fails, or speaks to another server, does not pass", async () => {
  const failed = await tried({ TRY_SAYS: GOOD, TRY_CODE: "1" })
  expect(failed.error?.message).toMatch(/--smoke failed \(1\):\nsmoke: ok[^]*server\.log ends:\nthe log's end/)
  expect(existsSync(dirname(failed.env.H7_HOME!))).toBe(false)
  const other = await tried({ TRY_SAYS: "smoke: ok, h7-server 1.2.30, protocol 8" })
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

test("a server that no longer listens is waited for until it has ended", async () => {
  const home = join(folder, "ending")
  mkdirSync(home)
  const server = Bun.spawn([process.execPath, "-e", "setTimeout(() => {}, 700)"])
  writeFileSync(join(home, "run.state"), `running ${server.pid} 1\n`)
  await stopServer(home)
  expect(lives(server.pid)).toBe(false)
})

test("a server that refuses to stop is ended, and does not hide what went wrong", async () => {
  // It listens, and answers every hello with nonsense.
  const script = join(folder, "refuses.ts")
  writeFileSync(
    script,
    `import { createServer } from "node:net"
import { writeFileSync } from "node:fs"
import { join } from "node:path"
import { serverAddress } from ${JSON.stringify(join(import.meta.dir, "socket.ts"))}
const home = process.env.H7_HOME!
createServer((socket) => {
  socket.on("error", () => {})
  socket.on("data", () => socket.write('{"type":"pong"}\\n'))
}).listen(serverAddress(home), () => writeFileSync(join(home, "ready"), ""))
`,
  )
  const home = join(folder, "refuses")
  mkdirSync(home)
  expect(serverAddress(home)).toBeTruthy()
  const server = Bun.spawn([process.execPath, script], { env: { ...process.env, H7_HOME: home } })
  while (!existsSync(join(home, "ready"))) await Bun.sleep(20)
  writeFileSync(join(home, "run.state"), `running ${server.pid} 1\n`)
  await expect(stopServer(home, 300)).rejects.toThrow("did not stop: ")
  await server.exited
  expect(lives(server.pid)).toBe(false)

  // The whole run waits its 20 s for such a server.
  const { error, env } = await tried({ TRY_SAYS: "the reason", TRY_CODE: "1", TRY_LISTENS: script })
  expect(error?.message).toMatch(/--smoke failed \(1\):\nthe reason[^]*the log's end[^]*and while cleaning up: h7-server of .* did not stop/)
  expect(existsSync(dirname(env.H7_HOME!))).toBe(false)
}, 60_000)

// Needs a built h7-server and fake-claude, as test/server.e2e.test.ts does.
const SERVER = before.H7_SERVER
test.skipIf(!SERVER)("the server the app started is stopped again", async () => {
  process.env.FAKE_CLAUDE = join(dirname(SERVER!), `fake-claude${process.platform === "win32" ? ".exe" : ""}`)
  let pid = 0
  const { error, env } = await tried({ TRY_SAYS: GOOD, TRY_SERVER: SERVER! }, {
    meanwhile: async (home) => {
      expect(await answers(home)).toBe(true)
      pid = Number(readFileSync(join(home, "run.state"), "utf8").split(" ")[1])
    },
  })
  expect(error).toBeUndefined()
  expect(pid).toBeGreaterThan(0)
  expect(lives(pid)).toBe(false)
  expect(existsSync(dirname(env.H7_HOME!))).toBe(false)
}, 60_000)
