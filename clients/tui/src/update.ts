// `h7 update [--check | --rollback] [--channel NAME | --pr N] [--path]`: runs the Python
// updater (`packaging/h7up`), found and started the way `h7 plugin` runs h7pkg.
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

import { type SpawnSyncOptions, type SpawnSyncReturns, spawnSync } from "node:child_process"
import { existsSync } from "node:fs"
import { dirname, join } from "node:path"

import { Codes } from "@h7/client"

import { h7Home } from "./connection/address"
import type { Request } from "./connection/port"
import type { Identity } from "./connection/sdk/identity"
import { failedWith } from "./connection/sdk/errors"
import { linkToStop, type StopDeps, stopOutcome } from "./connection/stop"
import { childStatus, fail } from "./exit"
import { findPython, type Python, repoTool } from "./plugin"
import type { SessionInfo, SessionsListResult } from "./model"

/** How often a waiting update looks at the threads. */
export const IDLE_POLL_MS = 500

/** What the server's stop says when a thread got busy after the last look (it keeps running). */
export const THREADS_BUSY = Codes.COMMAND_THREADS_BUSY

export const NO_PYTHON_UPDATE =
  "h7: h7 update needs Python 3.9 or later, and none was found (tried py -3, python3 and python); " +
  "it is at https://www.python.org/downloads/"

/** What runUpdate runs through; tests give fakes. */
export interface UpdateDeps {
  findPython?: (path: string | undefined) => Python | undefined
  /** The updater's folder (default updaterPath). */
  updater?: () => string | undefined
  spawn?: (program: string, args: string[], options: SpawnSyncOptions) => Pick<SpawnSyncReturns<string | Buffer>, "status" | "signal" | "error">
  /** Where a failure is said; default stderr. */
  err?: (text: string) => void
}

/** `H7_UP`, else `h7up` next to this executable, else (from the sources) the repo's `packaging/h7up`. */
export function updaterPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string | undefined {
  const options = [env.H7_UP, join(dirname(exe), "h7up"), repoTool("h7up")]
  return options.find((dir) => dir && existsSync(join(dir, "__main__.py")))
}

/** Runs `h7 update <argv>`; returns the exit code. Output goes to this terminal. */
export function runUpdate(argv: string[], env: NodeJS.ProcessEnv = process.env, exe = process.execPath, deps: UpdateDeps = {}): number {
  const python = (deps.findPython ?? findPython)(env.PATH ?? env.Path)
  if (!python) return fail(Codes.CLIENT_NO_PYTHON, NO_PYTHON_UPDATE, deps.err)
  const updater = deps.updater ? deps.updater() : updaterPath(env, exe)
  if (!updater) return fail(Codes.CLIENT_NO_UPDATER, "h7: the updater (h7up) is missing: it belongs next to h7, or set H7_UP to its folder", deps.err)
  const spawn: NonNullable<UpdateDeps["spawn"]> = deps.spawn ?? spawnSync
  const done = spawn(python.program, [...python.args, "-I", "-B", updater, "update", ...argv], {
    stdio: "inherit",
    windowsHide: true,
    env: { ...env, H7_HOME: h7Home(env), H7_UPDATE_EXE: exe, PYTHONDONTWRITEBYTECODE: "1" },
  })
  if (done.error) return fail(Codes.CLIENT_SPAWN_FAILED, `h7: could not run ${python.program}: ${done.error.message}`, deps.err)
  return childStatus(done)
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
  /**
   * Stops the server only if no thread is busy at that moment (0.6's
   * commands.stop with if_idle), else fails h7/command_threads_busy. Without
   * it the last step is a plain `server.stop`.
   */
  stopIfIdle?(): Promise<void>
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
  const pause = () => sleep(options.pollMs ?? IDLE_POLL_MS)
  for (;;) {
    const { sessions } = (await server.request({ type: "sessions.list" })) as SessionsListResult
    const busy = busyLines(sessions)
    if (busy.length === 0) {
      if (!server.stopIfIdle) break
      try {
        // The server looks again as it stops: a turn that started after
        // this look keeps it running, and the wait goes on.
        await server.stopIfIdle()
      } catch (error) {
        if (!failedWith(error, THREADS_BUSY)) throw error
        await pause()
        continue
      }
      if (said !== undefined) say(version !== undefined ? "every thread is idle: switching" : "every thread is idle: stopping the server")
      return
    }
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
    await pause()
  }
  if (said !== undefined) say(version !== undefined ? "every thread is idle: switching" : "every thread is idle: stopping the server")
  await server.request({ type: "server.stop" })
}

/** The link `h7 stop --when-idle` waits on: the threads as the server's tree has them. */
export interface IdleLink extends IdleServer {
  /** Resolves once the threads' tree has its first copy. */
  ready(): Promise<void>
  /** The link gave up for good (the server went). */
  onGone(handler: (error: Error) => void): void
  close(): void
}

/** Thrown into the wait when the link is gone: nothing is left to wait for. */
class Gone extends Error {}

/**
 * `h7 stop --when-idle [--update VERSION]` on the home's 0.6 server: what
 * to print and the exit code, as `stopServer`. A link that goes while it
 * waits is a server gone (stopped or crashed): nothing is left to wait for.
 */
export async function stopWhenIdle(
  home: string,
  version?: string,
  deps: Pick<StopDeps, "env" | "listens" | "pair"> & { connect?: (id: Identity) => Promise<IdleLink>; sleep?: (ms: number) => Promise<void>; say?: (text: string) => void } = {},
): Promise<{ code: number; text: string }> {
  const sdk = await import("./connection/sdk/identity")
  const linked = await linkToStop<IdleLink>(home, deps.connect ?? ((i) => sdk.connectSdk(i, { maxRedials: 0 })), deps)
  if (!linked.link) return { code: linked.code, text: linked.text }
  const server = linked.link
  let gone = false
  server.onGone(() => (gone = true))
  const pause = deps.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)))
  const sleep = async (ms: number) => {
    await pause(ms)
    if (gone) throw new Gone()
  }
  try {
    await server.ready()
    await waitIdleAndStop(server, { ...(version === undefined ? {} : { version }), say: deps.say ?? ((text) => console.log(text)), sleep })
  } catch (error) {
    if (error instanceof Gone) return { code: 0, text: "" }
    return stopOutcome(error)
  } finally {
    server.close()
  }
  return { code: 0, text: "" }
}
