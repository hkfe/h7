// Crash records for errors nobody caught in the window, in the format
// 0.5's server wrote (server/h7-server/src/bug.rs reads them for `h7 bug`),
// as `<home>/crashes/tui-<id>.json`, private, the newest 20 kept. Only the
// error is written (no messages, no transcript); it stays on this
// machine, and `h7 bug` scrubs it before anyone sees it.

import { closeSync, fsyncSync, mkdirSync, openSync, readdirSync, renameSync, statSync, unlinkSync, writeSync } from "node:fs"
import { join } from "node:path"

import { PROTOWIRE_VERSION } from "@h7/client"

import { CLIENT_VERSION } from "./version"

export const DIR = "crashes"
/** Records kept, of all components together (as the server keeps). */
export const KEEP = 20
const FRAMES = 100

/** Half a surrogate pair with no other half. */
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g

/** A record as one JSON line, half surrogate pairs (cut text) as U+FFFD. */
function encode(record: unknown): string {
  return `${JSON.stringify(record, (_key, value: unknown) => (typeof value === "string" ? value.replace(LONE_SURROGATE, "\uFFFD") : value))}\n`
}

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
let crashing = false

/** An uncaught error is being handled: the window must not leave another way. */
export function isCrashing(): boolean {
  return crashing
}

const pad = (n: number, width: number) => String(n).padStart(width, "0")

/**
 * `<yyyymmddThhmmssZ>-<nanos>-<pid>-<n>`, as the server's: unique, and in
 * time order as text. `subMs` is the part of a millisecond past `now`, in
 * nanoseconds (from the high resolution clock when it is now).
 */
export function crashId(now: Date, pid = process.pid, subMs = 0): string {
  const iso = now.toISOString()
  const stamp = `${iso.slice(0, 10).replaceAll("-", "")}T${iso.slice(11, 19).replaceAll(":", "")}Z`
  const nanos = now.getUTCMilliseconds() * 1_000_000 + Math.min(999_999, Math.max(0, Math.floor(subMs)))
  return `${stamp}-${pad(nanos, 9)}-${pad(pid, 10)}-${pad(next++, 6)}`
}

/** Nanoseconds past the current millisecond. */
function subMillisecond(): number {
  const ms = performance.timeOrigin + performance.now()
  return (ms - Math.floor(ms)) * 1_000_000
}

/** `value` as text, whatever it is (some objects cannot be made text). */
function describe(value: unknown): string {
  try {
    if (value instanceof Error) return `${value.name}: ${value.message}`
    return `thrown: ${String(value)}`
  } catch {
    return `thrown: an unprintable ${typeof value}`
  }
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
export function crashOf(error: unknown, now?: Date): Crash {
  const at = now ?? new Date()
  const err = error instanceof Error ? error : undefined
  let stack = ""
  try {
    stack = typeof err?.stack === "string" ? err.stack : ""
  } catch {}
  const frames = stack
    .split("\n")
    .map((l) => l.trim())
    .filter((l) => l.startsWith("at "))
    .slice(0, FRAMES)
  // `at f (path:1:2)` or `at path:1:2`; paths can have spaces.
  const first = frames[0]?.match(/\((.+:\d+:\d+)\)$/) ?? frames[0]?.match(/^at (.+:\d+:\d+)$/)
  return {
    v: 1,
    id: crashId(at, process.pid, now ? 0 : subMillisecond()),
    at: `${at.toISOString().slice(0, 19)}Z`,
    component: "tui",
    kind: "uncaught",
    recovered: false,
    version: CLIENT_VERSION,
    protocol: PROTOWIRE_VERSION,
    os: os(),
    arch: arch(),
    thread: null,
    message: describe(error),
    location: first?.[1] ?? null,
    backtrace: frames,
  }
}

/** Records in `dir` (`server-<id>.json`, `tui-<id>.json`, ids as {@link crashId} makes them), oldest first. */
function records(dir: string): string[] {
  const stamped = /^(server|tui)-(\d{8}T\d{6}Z-\d{9}-\d{10}-\d{6,})\.json$/
  return readdirSync(dir)
    .map((name) => ({ name, id: name.match(stamped)?.[2] }))
    .filter((r): r is { name: string; id: string } => r.id !== undefined)
    .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
    .map((r) => r.name)
}

/** Whether `path` is an empty file (gone or unreadable: not known to be). */
function empty(path: string): boolean {
  try {
    return statSync(path).size === 0
  } catch {
    return false
  }
}

/** A temporary file of a TUI record, as the server names its own: `<record>.<pid>-<n>.tmp`. */
const TEMP = /^tui-.+\.json\.\d+-\d+\.tmp$/

/** How long a temporary record file must be left before it is taken for one a killed writer left. */
const ABANDONED_MS = 60_000

/**
 * Writes `crash` as a new file only its owner reads (never over another), then keeps the newest {@link KEEP}.
 * As the server does, the name is taken first, empty, then the record written whole to a temporary file and
 * renamed over it: a writer killed or a disk full partway never leaves a broken record that counts toward
 * KEEP. A failed write removes both. `write` and `rename` are the real ones, or a test's stand-ins.
 */
export function writeCrash(
  home: string,
  crash: Crash,
  write: typeof writeSync = writeSync,
  rename: (from: string, to: string) => void = renameHeld,
): string {
  const dir = join(home, DIR)
  mkdirSync(dir, { recursive: true })
  const path = join(dir, `tui-${crash.id}.json`)
  const temp = `${path}.${process.pid}-${next++}.tmp`
  // Half surrogate pairs become U+FFFD: the server's JSON reader refuses them.
  const bytes = Buffer.from(encode(crash))
  closeSync(openSync(path, "wx", 0o600))
  let whole = false
  try {
    const fd = openSync(temp, "wx", 0o600)
    try {
      for (let done = 0; done < bytes.length; ) done += write(fd, bytes, done)
      fsyncSync(fd)
    } finally {
      closeSync(fd)
    }
    rename(temp, path)
    whole = true
  } finally {
    if (!whole) {
      for (const left of [temp, path]) {
        try {
          unlinkSync(left)
        } catch {}
      }
    }
  }
  prune(dir)
  return path
}

/** Error codes of a rename on Windows that another program (an indexer, an antivirus) holds up for a moment. */
const HELD = new Set(["EPERM", "EBUSY", "EACCES"])

/**
 * Renames `from` over `to`. On Windows a program that has the file open makes that fail for a moment: it is
 * tried again a few times, as the server's `atomic::replace` does. `rename` is `renameSync`, or a test's stand-in.
 */
export function renameHeld(
  from: string,
  to: string,
  rename: typeof renameSync = renameSync,
  windows: boolean = process.platform === "win32",
): void {
  for (let tries = 0; ; tries++) {
    try {
      return rename(from, to)
    } catch (e) {
      const code = (e as NodeJS.ErrnoException)?.code
      if (!windows || tries >= 10 || code === undefined || !HELD.has(code)) throw e
      // A crashing window cannot wait for a timer: the wait blocks.
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20 * (tries + 1))
    }
  }
}

/**
 * Keeps the newest {@link KEEP} records in `dir`. An empty record is a reservation (its writer may still be
 * at work, or was killed): it does not count toward KEEP, as in the server's `prune`. A TUI temporary file
 * left longer than {@link ABANDONED_MS} is one a killed writer left: it goes.
 */
function prune(dir: string): void {
  const all = records(dir).filter((name) => !empty(join(dir, name)))
  for (const name of all.slice(0, Math.max(0, all.length - KEEP))) {
    try {
      unlinkSync(join(dir, name))
    } catch {}
  }
  for (const name of readdirSync(dir).filter((n) => TEMP.test(n))) {
    try {
      const path = join(dir, name)
      if (Date.now() - statSync(path).mtimeMs >= ABANDONED_MS) unlinkSync(path)
    } catch {}
  }
}

export type Leaving = {
  /** Puts the terminal back (leaves the alternate screen). */
  restore: () => Promise<void>
  exit: (code: number) => void
  stderr: (text: string) => void
  now?: () => Date
  /** What is typed and not sent, said after the terminal is back so it is not lost. */
  unsent?: () => string
}

/**
 * What an uncaught error or rejection does: write its record (a failure
 * to is said, not thrown), put the terminal back, say so, exit 1. Once:
 * a second error while leaving changes nothing.
 */
export function crashHandler(home: () => string, leaving: Leaving): (error: unknown) => Promise<void> {
  let done = false
  const say = (text: string) => {
    try {
      leaving.stderr(text)
    } catch {}
  }
  return async (error) => {
    if (done) return
    done = true
    crashing = true
    try {
      let said = ""
      try {
        const where = writeCrash(home(), crashOf(error, leaving.now?.()))
        said = `h7: a record is in ${where}; \`h7 bug\` writes a report you can read. Nothing is sent.\n`
      } catch (e) {
        said = `h7: could not record the crash: ${describe(e)}\n`
      }
      try {
        await leaving.restore()
      } catch {}
      // After the terminal is back, or it would be drawn over.
      say(`h7: stopped on an error nobody expected: ${describe(error)}\n`)
      say(said)
      let unsent = ""
      try {
        unsent = leaving.unsent?.() ?? ""
      } catch {}
      if (unsent) say(`h7: not sent:\n${unsent}\n`)
    } finally {
      leaving.exit(1)
    }
  }
}

/** Sends uncaught errors and rejections to {@link crashHandler}. */
export function installCrashHandlers(home: () => string, leaving: Leaving): void {
  const handle = crashHandler(home, leaving)
  process.on("uncaughtException", (error) => void handle(error))
  process.on("unhandledRejection", (reason) => void handle(reason))
}
