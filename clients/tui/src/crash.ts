// Crash records for errors nobody caught in the window: the same format
// as the server's (server/h7-server/src/crash.rs), as
// `<home>/crashes/tui-<id>.json`, private, the newest 20 kept. Only the
// error is written (no messages, no transcript); it stays on this
// machine, and `h7 bug` scrubs it before anyone sees it.

import { closeSync, mkdirSync, openSync, readdirSync, unlinkSync, writeSync } from "node:fs"
import { join } from "node:path"

import { CLIENT_VERSION } from "./connection/client"
import { PROTOCOL } from "./protocol"

export const DIR = "crashes"
/** Records kept, of all components together (as the server keeps). */
export const KEEP = 20
const FRAMES = 100

export type Crash = {
  v: 1
  id: string
  at: string
  component: "tui"
  kind: "uncaught"
  recovered: false
  version: string
  protocol: number
  os: string
  arch: string
  thread: string | null
  message: string
  location: string | null
  backtrace: string[]
}

let next = 0

const pad = (n: number, width: number) => String(n).padStart(width, "0")

/** `<yyyymmddThhmmssZ>-<nanos>-<pid>-<n>`, as the server's: unique, and in time order as text. */
export function crashId(now: Date, pid = process.pid): string {
  const iso = now.toISOString()
  const stamp = `${iso.slice(0, 10).replaceAll("-", "")}T${iso.slice(11, 19).replaceAll(":", "")}Z`
  const nanos = now.getUTCMilliseconds() * 1_000_000
  return `${stamp}-${pad(nanos, 9)}-${pad(pid, 10)}-${pad(next++ % 1_000_000, 6)}`
}

/** Rust's names for the platform, as the server writes them. */
function os(): string {
  const names: Record<string, string> = { win32: "windows", darwin: "macos" }
  return names[process.platform] ?? process.platform
}

function arch(): string {
  const names: Record<string, string> = { x64: "x86_64", arm64: "aarch64", ia32: "x86" }
  return names[process.arch] ?? process.arch
}

/** The record of `error` (anything thrown), at `now`. */
export function crashOf(error: unknown, now = new Date()): Crash {
  const err = error instanceof Error ? error : undefined
  const message = err ? `${err.name}: ${err.message}` : `thrown: ${String(error)}`
  const frames = (err?.stack ?? "")
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.startsWith("at "))
    .slice(0, FRAMES)
  const first = frames[0]?.match(/\(?([^\s()]+:\d+:\d+)\)?$/)
  return {
    v: 1,
    id: crashId(now),
    at: `${now.toISOString().slice(0, 19)}Z`,
    component: "tui",
    kind: "uncaught",
    recovered: false,
    version: CLIENT_VERSION,
    protocol: PROTOCOL,
    os: os(),
    arch: arch(),
    thread: null,
    message,
    location: first?.[1] ?? null,
    backtrace: frames,
  }
}

/** Records in `dir` the server also counts: `server-<id>.json`, `tui-<id>.json`, oldest first. */
function records(dir: string): string[] {
  const stamped = /^(server|tui)-(\d{8}T[^.]+)\.json$/
  return readdirSync(dir)
    .map((name) => ({ name, id: name.match(stamped)?.[2] }))
    .filter((r): r is { name: string; id: string } => r.id !== undefined)
    .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
    .map((r) => r.name)
}

/** Writes `crash` as a new file only its owner reads (never over another), then keeps the newest {@link KEEP}. */
export function writeCrash(home: string, crash: Crash): string {
  const dir = join(home, DIR)
  mkdirSync(dir, { recursive: true })
  const path = join(dir, `tui-${crash.id}.json`)
  const fd = openSync(path, "wx", 0o600)
  try {
    writeSync(fd, `${JSON.stringify(crash, null, 2)}\n`)
  } finally {
    closeSync(fd)
  }
  const all = records(dir)
  for (const name of all.slice(0, Math.max(0, all.length - KEEP))) {
    try {
      unlinkSync(join(dir, name))
    } catch {}
  }
  return path
}

export type Leaving = {
  /** Puts the terminal back (leaves the alternate screen). */
  restore: () => Promise<void>
  exit: (code: number) => void
  stderr: (text: string) => void
  now?: () => Date
}

/**
 * What an uncaught error or rejection does: write its record (a failure
 * to is said, not thrown), put the terminal back, say so, exit 1. Once:
 * a second error while leaving changes nothing.
 */
export function crashHandler(home: () => string, leaving: Leaving): (error: unknown) => Promise<void> {
  let done = false
  return async (error) => {
    if (done) return
    done = true
    let where = ""
    try {
      where = writeCrash(home(), crashOf(error, leaving.now?.()))
    } catch (e) {
      where = ""
      leaving.stderr(`h7: could not record the crash: ${e instanceof Error ? e.message : String(e)}\n`)
    }
    try {
      await leaving.restore()
    } catch {}
    const what = error instanceof Error ? error.message : String(error)
    leaving.stderr(`h7: stopped on an error nobody expected: ${what}\n`)
    if (where) leaving.stderr(`h7: a record is in ${where}; \`h7 bug\` writes a report you can read. Nothing is sent.\n`)
    leaving.exit(1)
  }
}

/** Sends uncaught errors and rejections to {@link crashHandler}. */
export function installCrashHandlers(home: () => string, leaving: Leaving): void {
  const handle = crashHandler(home, leaving)
  process.on("uncaughtException", (error) => void handle(error))
  process.on("unhandledRejection", (reason) => void handle(reason))
}
