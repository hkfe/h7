// Runs an unpacked or installed app once with --smoke, as on a machine with
// no H7: a home of its own, no H7_SERVER and no installed H7, so the only
// server to be found is the one beside the app (src-tauri/src/start.rs).
// The server it started is stopped again.

import { spawnSync } from "node:child_process"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"

import { Client, OpenError } from "../src/connection/client"
import { socketTransport } from "../test/socket"
import { DESKTOP } from "./installers"

export type Env = Record<string, string | undefined>

export interface TryOptions {
  /** What starts the app when it is not `app` itself: `["xvfb-run", "-a"]`. */
  before?: string[]
  /** More variables for it; undefined takes one away. */
  env?: Env
  /** The version its server must have. */
  version: string
  /** Called while the server still runs, before it is stopped; `env` is what the app had. */
  meanwhile?: (home: string, env: Env) => Promise<void> | void
}

/** The end of the server's log, to go with a failure: its home is deleted. */
function logEnd(home: string): string {
  const log = join(home, "server.log")
  return existsSync(log) ? `\nserver.log ends:\n${readFileSync(log, "utf8").trimEnd().split("\n").slice(-20).join("\n")}` : ""
}

/** An H7 home of its own in `folder`, and the variables that keep a server
 * and an app there: away from the user's data, and from any other h7-server.
 * `claude` is $FAKE_CLAUDE, never the real one. */
export function trialHome(folder: string): { home: string; env: Env } {
  const claude = process.env.FAKE_CLAUDE
  if (!claude || !existsSync(claude)) throw new Error("set FAKE_CLAUDE to a built fake-claude (cargo build -p fake-claude)")
  for (const dir of ["home", "claude", "codex"]) mkdirSync(join(folder, dir), { recursive: true })
  const home = join(folder, "home")
  writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(claude)}\n`)
  const env: Env = {
    ...process.env,
    H7_HOME: home,
    H7_LOCK_DIR: join(folder, "locks"),
    CLAUDE_CONFIG_DIR: join(folder, "claude"),
    CODEX_HOME: join(folder, "codex"),
    H7_SERVER: undefined,
  }
  return { home, env }
}

/** Runs `use`, then all it gave to `later`, the last first, whatever fails.
 * The first error is the one that matters: the others only follow its words. */
export async function cleaned<T>(use: (later: (cleanup: () => Promise<void> | void) => void) => Promise<T>): Promise<T> {
  const cleanups: (() => Promise<void> | void)[] = []
  const errors: Error[] = []
  let result: T | undefined
  try {
    result = await use((cleanup) => void cleanups.push(cleanup))
  } catch (error) {
    errors.push(error as Error)
  }
  for (const cleanup of cleanups.reverse()) {
    try {
      await cleanup()
    } catch (error) {
      errors.push(error as Error)
    }
  }
  if (errors.length > 1) throw new Error(errors.map(({ message }) => message).join("\nand while cleaning up: "), { cause: errors[0] })
  if (errors.length > 0) throw errors[0]
  return result as T
}

/** The line `--smoke` printed. Throws with all it said when it did not pass. */
export async function tryApp(app: string, options: TryOptions): Promise<string> {
  // Short: a socket's path has little room.
  const temp = mkdtempSync(join(process.platform === "win32" ? tmpdir() : "/tmp", "h7p-"))
  return cleaned(async (later) => {
    later(() => rmSync(temp, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 }))
    const trial = trialHome(temp)
    const env = { ...trial.env, ...options.env }
    const home = trial.home
    later(() => stopServer(home))
    // The chat the smoke run writes to, once there is one.
    const chat = join(DESKTOP, "scripts", "smoke_chat.ts")
    if (existsSync(chat)) spawnSync(process.execPath, [chat], { env, stdio: "inherit" })
    const [command, ...args] = [...(options.before ?? []), resolve(app), "--smoke"]
    const done = spawnSync(command!, args, { env, cwd: temp, encoding: "utf8", timeout: 120_000 })
    const said = `${done.stdout ?? ""}${done.stderr ?? ""}`.trim()
    if (done.status !== 0) throw new Error(`${app} --smoke failed (${done.error?.message ?? done.status ?? done.signal}):\n${said}${logEnd(home)}`)
    if (!said.includes(`h7-server ${options.version},`)) throw new Error(`${app} --smoke did not speak to h7-server ${options.version}:\n${said}`)
    await options.meanwhile?.(home, env)
    return said
  })
}

/** True when a server of `home` answers. */
export async function answers(home: string): Promise<boolean> {
  try {
    const client = await Client.connect(socketTransport(home))
    client.close()
    return true
  } catch (error) {
    if (error instanceof OpenError && error.kind === "nothing_listens") return false
    throw error
  }
}

/** The process of the server of `home`, as it wrote it down (server/h7-server/src/crash.rs, RUN_STATE). */
function serverPid(home: string): number | undefined {
  const state = join(home, "run.state")
  const pid = existsSync(state) ? /^running (\d+) /.exec(readFileSync(state, "utf8"))?.[1] : undefined
  return pid === undefined ? undefined : Number(pid)
}

function lives(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== "ESRCH"
  }
}

/** Asks the server of `home` to stop, and waits until its process has ended:
 * it stops listening first, and still writes to its home after that. One that
 * does not stop within `patience` ms is ended, and that is an error. */
export async function stopServer(home: string, patience = 20_000): Promise<void> {
  const deadline = Date.now() + patience
  let pid: number | undefined
  let why = ""
  for (;;) {
    pid = serverPid(home) ?? pid
    let listens = true
    try {
      const client = await Client.connect(socketTransport(home, patience))
      // The connection may end before the answer comes, or no answer at all.
      await Promise.race([client.request({ type: "server.stop" }).catch(() => undefined), Bun.sleep(Math.max(0, deadline - Date.now()))])
      client.close()
    } catch (error) {
      listens = !(error instanceof OpenError && error.kind === "nothing_listens")
      if (listens) why = `: ${(error as Error).message}`
    }
    if (!listens && (pid === undefined || !lives(pid))) return
    if (Date.now() > deadline) break
    await Bun.sleep(100)
  }
  // Not left behind: it is the trial's own.
  if (pid !== undefined && lives(pid)) process.kill(pid, "SIGKILL")
  throw new Error(`h7-server of ${home} did not stop${why}`)
}
