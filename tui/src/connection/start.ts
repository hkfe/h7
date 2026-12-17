// Connecting at startup: start h7-server if nothing listens yet.

import { spawn } from "node:child_process"
import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { dirname, join } from "node:path"

import { Client } from "./client"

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

/** True when the error says nothing listens at the address: no server runs. */
export function nothingListens(error: unknown): boolean {
  const code = (error as NodeJS.ErrnoException).code
  return code === "ENOENT" || code === "ECONNREFUSED"
}

export interface StartOptions {
  address: string
  /** The home's server key: only a server that proves it knows it is used. */
  key?: string
  server?: string
  timeoutMs?: number
  /**
   * Starts the server; by default a detached process. It may return how to
   * tell that the server already exited, so the wait ends then.
   */
  start?: (path: string) => Started | void
}

/** A server that was started: why it exited, once it has. */
export interface Started {
  exited(): string | undefined
}

function startDetached(path: string): Started {
  if (!existsSync(path)) throw new Error(`h7-server not found at ${path} (set H7_SERVER)`)
  // The machine's one server runs in the home folder, not in the folder of
  // the window that happened to start it: it would keep that folder locked
  // on Windows for as long as it lives, and a chat whose folder is gone
  // would fall back to it.
  const child = spawn(path, [], { cwd: homedir(), detached: true, stdio: "ignore", windowsHide: true })
  let exit: string | undefined
  child.on("exit", (code, signal) => (exit = signal ? `it was stopped (${signal})` : `it exited with code ${code}`))
  child.on("error", (error) => (exit = error.message))
  child.unref()
  return { exited: () => exit }
}

/** Connects, starting the server first when nothing listens. */
export async function connectOrStart(options: StartOptions): Promise<Client> {
  try {
    return await Client.connect(options.address, undefined, options.key)
  } catch (error) {
    if (!nothingListens(error)) throw error
  }
  const started = (options.start ?? startDetached)(options.server ?? serverPath())
  const deadline = Date.now() + (options.timeoutMs ?? START_TIMEOUT_MS)
  for (;;) {
    await Bun.sleep(RETRY_MS)
    // Read before connecting: a server that exits after another took its place still finds that one.
    const exited = started ? started.exited() : undefined
    try {
      return await Client.connect(options.address, undefined, options.key)
    } catch (error) {
      if (!nothingListens(error)) throw new Error(`could not reach h7-server at ${options.address}: ${(error as Error).message}`)
      if (exited !== undefined) throw new Error(`h7-server stopped before it listened at ${options.address}: ${exited}`)
      if (Date.now() >= deadline) {
        throw new Error(`could not reach h7-server at ${options.address}: ${(error as Error).message}`)
      }
    }
  }
}
