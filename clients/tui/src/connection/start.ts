// Connecting at startup: start the H7 server if nothing listens yet.

import { spawn } from "node:child_process"
import { existsSync, readFileSync, statSync } from "node:fs"
import { homedir } from "node:os"
import { dirname, join } from "node:path"

import { Codes, isCode } from "@h7/client"

/**
 * How long to wait for a server that was just started, while it runs. A
 * new server first waits up to 15 s for the one stopping before it to let
 * go of the home (h7-server's lock::WAIT), so this is longer than that.
 */
export const START_TIMEOUT_MS = 20_000
const RETRY_MS = 100

/** `H7_SERVER`, else `h7-server` next to this executable. */
export function serverPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string {
  if (env.H7_SERVER) return env.H7_SERVER
  const name = process.platform === "win32" ? "h7-server.exe" : "h7-server"
  return join(dirname(exe), name)
}

/** The 0.6 server: since the cutover it is `h7-server` too (`serverPath`). */
export function serverPath06(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string {
  return serverPath(env, exe)
}

const codeOf = (error: unknown) => (error as NodeJS.ErrnoException).code

/** True when the error says nothing listens at the address: no server runs. */
export function nothingListens(error: unknown): boolean {
  const code = codeOf(error)
  if (code === "ENOENT" || code === "ECONNREFUSED") return true
  // The SDK's pipe dial says so only in its message (Plan 12 Task 5).
  if (!isCode(error, Codes.SDK_CLOSED)) return false
  const said = `${(error as Error).message} ${(error as { causeText?: string }).causeText ?? ""}`
  return /ENOENT|ECONNREFUSED/.test(said)
}

/**
 * A connect error, said plainly: a pipe the window may not open belongs to
 * a server started as administrator (or by another user).
 */
export function connectError(error: unknown, address: string): Error {
  const code = codeOf(error)
  if (code === "EPERM" || code === "EACCES") {
    return new Error(
      `cannot open ${address} (${code}): an h7-server started as administrator, or by another user, holds it; ` +
        "stop it with `h7 stop` from an elevated terminal (or as that user), then start h7 again",
    )
  }
  return error as Error
}

export interface StartOptions<T> {
  address: string
  server?: string
  /** The server's log (`<home>/logs/server.log`): its last line says why a server that exited did. */
  log?: string
  timeoutMs?: number
  /** How to connect: a refusal whose error says nothing listens starts the server. */
  connect: () => Promise<T>
  /**
   * Starts the server; by default a detached process. It may return how to
   * tell that the server already exited, so the wait ends then.
   */
  start?: (path: string) => Started | void
}

/** A server that was started: why it exited, once it has. */
export interface Started {
  exited(): string | undefined
  /** Ends it at once, if it still runs (a playground that goes before its server listens). */
  kill?(): void
}

/** Starts `path` hidden and detached. A bare name (no folder) is looked up on PATH. */
export function startDetached(path: string, args: string[] = []): Started {
  if (/[\\/]/.test(path) && !existsSync(path)) throw new Error(`h7-server not found at ${path} (set H7_SERVER)`)
  // The machine's one server runs in the home folder, not in the folder of
  // the window that happened to start it: it would keep that folder locked
  // on Windows for as long as it lives, and a chat whose folder is gone
  // would fall back to it.
  const child = spawn(path, args, { cwd: homedir(), detached: true, stdio: "ignore", windowsHide: true })
  let exit: string | undefined
  child.on("exit", (code, signal) => (exit = signal ? `it was stopped (${signal})` : `it exited with code ${code}`))
  child.on("error", (error) => (exit = `cannot start ${path}: ${error.message}`))
  child.unref()
  return { exited: () => exit, kill: () => void child.kill() }
}

/**
 * The last line of the server's log, without its time (an RFC 3339 time
 * and level padding, or 0.5's seconds), if it was written since `since`.
 */
function lastLogLine(log: string | undefined, since: number): string | undefined {
  if (!log) return undefined
  try {
    // An older line is an earlier server's: this one exited before it wrote.
    if (statSync(log).mtimeMs < since - 1000) return undefined
    const last = readFileSync(log, "utf8").trimEnd().split("\n").pop()?.trim()
    return last ? last.replace(/^(\d{4}-\d\d-\d\dT\S+|\d+)\s+/, "") : undefined
  } catch {
    return undefined
  }
}

/** Connects, starting the server first when nothing listens. */
export async function connectOrStart<T>(options: StartOptions<T>): Promise<T> {
  const connect = options.connect
  try {
    return await connect()
  } catch (error) {
    if (!nothingListens(error)) throw connectError(error, options.address)
  }
  const since = Date.now()
  const started = (options.start ?? startDetached)(options.server ?? serverPath06())
  const deadline = Date.now() + (options.timeoutMs ?? START_TIMEOUT_MS)
  for (;;) {
    await Bun.sleep(RETRY_MS)
    // Read before connecting: a server that exits after another took its place still finds that one.
    const exited = started ? started.exited() : undefined
    try {
      return await connect()
    } catch (error) {
      const denied = connectError(error, options.address)
      if (denied !== error) throw denied
      if (!nothingListens(error)) throw new Error(`could not reach h7-server at ${options.address}: ${(error as Error).message}`, { cause: error })
      if (exited !== undefined) {
        // Why it exited is in its log: a config.toml that does not parse, a lock another holds.
        const line = lastLogLine(options.log, since)
        const said = line ? `: ${line}` : ""
        const see = options.log ? ` (see ${options.log})` : ""
        throw new Error(`h7-server stopped before it listened at ${options.address}: ${exited}${said}${see}`)
      }
      if (Date.now() >= deadline) {
        throw new Error(`could not reach h7-server at ${options.address}: ${(error as Error).message}`, { cause: error })
      }
    }
  }
}
