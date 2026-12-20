// `h7 update [--check | --rollback] [--channel NAME | --pr N] [--path]`: runs the Python
// updater (`tools/h7up`), found and started the way `h7 plugin` runs h7pkg.
// An H7 that `python install.py` installed is rebuilt from its clone; one
// unpacked from a release archive gets the latest GitHub release (checked
// against SHA256SUMS). Either way the new version goes into
// `<home>/versions/`, the server is stopped and `<home>/bin` switches to
// it. `H7_UPDATE_EXE` tells the updater which h7 runs, so it can adopt an
// unpacked archive.
//
// The server stops only once every thread is idle (unless `h7 update
// --now`): the updater runs the new h7's `h7 stop --when-idle --update
// VERSION` (`stopWhenIdle`), which lists the running turns and open
// approvals, tells the windows the version is ready (their status line
// says so), and stops the server once none is left.

import { spawnSync } from "node:child_process"
import { existsSync } from "node:fs"
import { dirname, join } from "node:path"

import { h7Home } from "./connection/address"
import { Client, ServerError, type Request } from "./connection/client"
import { nothingListens } from "./connection/start"
import { findPython, repoTool } from "./plugin"
import type { SessionInfo, SessionsListResult } from "./protocol"

/** How often a waiting update looks at the threads. */
export const IDLE_POLL_MS = 500

export const NO_PYTHON_UPDATE =
  "h7 update needs Python 3.9 or later, and none was found (tried py -3, python3 and python). " +
  "Install it from https://www.python.org/downloads/ and try again."

/** `H7_UP`, else `h7up` next to this executable, else (from the sources) the repo's `tools/h7up`. */
export function updaterPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string | undefined {
  const options = [env.H7_UP, join(dirname(exe), "h7up"), repoTool("h7up")]
  return options.find((dir) => dir && existsSync(join(dir, "__main__.py")))
}

/** Runs `h7 update <argv>`; returns the exit code. Output goes to this terminal. */
export function runUpdate(argv: string[], env: NodeJS.ProcessEnv = process.env, exe = process.execPath): number {
  const python = findPython(env.PATH ?? env.Path)
  if (!python) {
    process.stderr.write(`${NO_PYTHON_UPDATE}\n`)
    return 1
  }
  const updater = updaterPath(env, exe)
  if (!updater) {
    process.stderr.write("h7: the updater (h7up) is missing: it belongs next to h7, or set H7_UP to its folder\n")
    return 1
  }
  const done = spawnSync(python.program, [...python.args, "-I", "-B", updater, "update", ...argv], {
    stdio: "inherit",
    windowsHide: true,
    env: { ...env, H7_HOME: h7Home(env), H7_UPDATE_EXE: exe, PYTHONDONTWRITEBYTECODE: "1" },
  })
  if (done.error) {
    process.stderr.write(`h7: could not run ${python.program}: ${done.error.message}\n`)
    return 1
  }
  return done.status ?? 1
}

/** What an update waits for, one line per thread: a running turn, or a question or approval open. */
export function busyLines(sessions: SessionInfo[]): string[] {
  return sessions
    .filter((s) => s.busy || s.waiting)
    .map((s) => {
      const name = s.title || s.cwd
      if (s.waiting) return `${name}: waits for an answer${s.asks ? ` (${s.asks})` : ""}`
      return `${name}: a turn is running${s.action ? ` (${s.action})` : ""}`
    })
}

/** What `waitIdleAndStop` needs of the connection. */
export interface IdleServer {
  request(request: Request): Promise<unknown>
}

export interface IdleOptions {
  /** The version `h7 update` waits to switch to: the windows are told. */
  version?: string
  say: (text: string) => void
  sleep?: (ms: number) => Promise<void>
  pollMs?: number
}

/**
 * Waits until no thread runs a turn or waits for an answer, saying what
 * it waits for (again only when that changes), then stops the server.
 * With a `version`, the windows hear it is ready meanwhile (a server too
 * old for `server.update_ready` is still waited on, its windows untold).
 */
export async function waitIdleAndStop(server: IdleServer, options: IdleOptions): Promise<void> {
  const { version, say } = options
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)))
  if (version !== undefined) {
    try {
      await server.request({ type: "server.update_ready", version })
    } catch {
      // An older server: it is waited on all the same.
    }
  }
  let said: string | undefined
  for (;;) {
    const { sessions } = (await server.request({ type: "sessions.list" })) as SessionsListResult
    const busy = busyLines(sessions)
    if (busy.length === 0) break
    const now = busy.join("\n")
    if (now !== said) {
      if (said === undefined) {
        say(
          version !== undefined
            ? `H7 ${version} is ready. It switches once these are done (to switch at once: Ctrl+C, then run the same command with --now):`
            : "the server stops once these are done:",
        )
      }
      busy.forEach((line) => say(`  ${line}`))
      said = now
    }
    await sleep(options.pollMs ?? IDLE_POLL_MS)
  }
  if (said !== undefined) say(version !== undefined ? "every thread is idle: switching" : "every thread is idle: stopping the server")
  await server.request({ type: "server.stop" })
}

/**
 * `h7 stop --when-idle [--update VERSION]`: what to print and the exit
 * code, as `stopServer`. A connection that ends while it waits is a
 * server gone (stopped or crashed): nothing is left to wait for.
 */
export async function stopWhenIdle(address: string, version?: string): Promise<{ code: number; text: string }> {
  let client: Client
  try {
    client = await Client.connectAny(address)
  } catch (error) {
    if (nothingListens(error)) return { code: 0, text: "h7-server is not running" }
    return { code: 1, text: `h7: cannot reach h7-server: ${(error as Error).message}` }
  }
  try {
    await waitIdleAndStop(client, { version, say: (text) => console.log(text) })
  } catch (error) {
    return whenIdleFailed(error, client.isClosed)
  } finally {
    client.close()
  }
  return { code: 0, text: "" }
}

/**
 * What `stopWhenIdle` says when the wait throws: a connection that ended
 * (`closed`) is a server gone, so 0; any other error (a refused request,
 * a bug) is a failure, so the updater does not think the server stopped.
 */
export function whenIdleFailed(error: unknown, closed: boolean): { code: number; text: string } {
  if (closed && !(error instanceof ServerError)) return { code: 0, text: "" }
  const message = error instanceof Error ? error.message : String(error)
  return { code: 1, text: `h7: h7-server did not stop: ${message}` }
}
