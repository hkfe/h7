// `h7 bug ...`: h7-server writes the report (`h7-server bug`), scrubbed
// with the core scrubber; nothing is sent anywhere. `h7 debug ...` is
// `h7-server debug ...` the same way.
//
// When this home's server is running, h7 bug asks it first (contract spec
// 8.5): its version and its clients go in the report. Only if the person
// says yes in a terminal does it also attach the server's replay ring, the
// last 10 minutes of debug records, redacted as `h7 debug --redact` does.
// No is the default, and without a terminal it never asks.

import { spawnSync } from "node:child_process"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"

import { h7Home } from "./connection/address"
import { serverPath } from "./connection/start"
import type { DebugLink, DebugRecord, RingHeld, ServerState } from "./debug"

/** What h7 bug asks before it attaches the replay ring. */
export const ATTACH_ASK = "Attach the last 10 minutes of debug records (redacted)? [y/N] "

/** What h7 bug hands `h7-server bug --live`: the lines it shows, nothing else. */
export interface LiveReport {
  /** The server and its clients, one line each. */
  server: string[]
  /** How far back the ring held; unset when no records were attached. */
  ring?: string
  /** One redacted record a line, as JSON; unset when none were attached. */
  records?: string[]
}

export interface BugDeps {
  env?: NodeJS.ProcessEnv
  /** Links to the running server as `h7 debug` does; a reason when it cannot. */
  link?: (home: string) => Promise<DebugLink | string>
  /** Whether both stdin and stdout are a terminal, so it may ask. */
  terminal?: boolean
  /** Asks one question and reads the answer. */
  ask?: (question: string) => Promise<string>
  /** Runs `h7-server bug ...argv`; its exit code. */
  run?: (argv: string[], env: NodeJS.ProcessEnv) => number
  /** What is said beside the report; default stderr. */
  note?: (text: string) => void
}

/** `h7 bug ...`: its exit code. */
export async function runBug(argv: string[], deps: BugDeps = {}): Promise<number> {
  const env = deps.env ?? process.env
  const run = deps.run ?? ((a: string[], e: NodeJS.ProcessEnv) => runServer("bug", a, e))
  // --list only lists crashes; --live is h7's own to pass.
  if (argv.includes("--list") || argv.includes("--live")) return run(argv, env)
  const at = argv.indexOf("--home")
  const home = at >= 0 && argv[at + 1] !== undefined ? argv[at + 1]! : h7Home(env)
  const live = await askServer(home, env, deps)
  if (!live) return run(argv, env)
  const dir = mkdtempSync(join(tmpdir(), "h7-bug-"))
  const file = join(dir, "live.json")
  try {
    writeFileSync(file, JSON.stringify(live), { mode: 0o600 })
    return run([...argv, "--live", file], env)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

/** What the running server says for the report; undefined when none answers. */
export async function askServer(home: string, env: NodeJS.ProcessEnv, deps: BugDeps = {}): Promise<LiveReport | undefined> {
  const note = deps.note ?? ((text: string) => void process.stderr.write(`${text}\n`))
  const debug = await import("./debug")
  const linked = await (deps.link ?? (async (h: string) => {
    const got = await debug.linkDebug(h, { env })
    return got.link ?? got.text.replace(/^h7 debug: /, "")
  }))(home)
  if (typeof linked === "string") {
    note(`h7 bug: the report has no live section (${linked})`)
    return undefined
  }
  try {
    let live: LiveReport
    let node: string
    try {
      const state = await linked.state()
      node = state.server.node
      live = { server: liveLines(state, debug) }
    } catch (error) {
      note(`h7 bug: the report has no live section: h7-server did not answer (${(error as Error).message})`)
      return undefined
    }
    const terminal = deps.terminal ?? (process.stdin.isTTY === true && process.stdout.isTTY === true)
    if (!terminal) {
      note("h7 bug: no terminal to ask in, so no debug records are attached")
      return live
    }
    const answer = await (deps.ask ?? askLine)(ATTACH_ASK)
    if (!/^y(es)?$/i.test(answer.trim())) return live
    try {
      const records: string[] = []
      let ring: RingHeld | undefined
      for await (const item of linked.since({ ms: 0, includeSelf: false, kinds: ["plugin"] })) {
        if ("ring" in item) ring = item.ring
        else records.push(recordLine(debug.redact(item.record), node))
      }
      live.ring = ring ? debug.ringText(ring, ring.keepMs, Date.now()) : "the server did not say what its ring holds"
      live.records = records
    } catch (error) {
      note(`h7 bug: no debug records are attached: h7-server did not give them (${(error as Error).message})`)
    }
    return live
  } finally {
    await linked.close()
  }
}

/** The server and its clients: versions and kinds, no address. */
function liveLines(state: ServerState, debug: typeof import("./debug")): string[] {
  const s = state.server
  const lines = [`h7-server ${s.version}, up since ${new Date(s.started).toISOString()}`]
  for (const c of state.clients) {
    const kind = debug.clientKind(c.address) || c.kind
    lines.push(`client ${debug.shortClient(c.address)}: ${kind}, wire v${c.version}, version ${c.clientVersion ?? "unknown"}`)
  }
  if (state.clients.length === 0) lines.push("no client is linked")
  return lines
}

/** A record as one JSON line, this node's address (it names its owner) left out. */
function recordLine(r: DebugRecord, node: string): string {
  const json = JSON.stringify(r)
  return node.length > 0 ? json.split(node).join("h7://<node>") : json
}

/** Asks `question` on the terminal; the line typed, empty at end of input. */
function askLine(question: string): Promise<string> {
  const rl = createInterface({ input: process.stdin, output: process.stdout })
  return new Promise<string>((resolve) => {
    rl.on("close", () => resolve(""))
    rl.question(question, (answer) => {
      resolve(answer)
      rl.close()
    })
  })
}

/** Runs `h7-server <command> ...argv` in this terminal; its exit code. */
export function runServer(command: string, argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const server = serverPath(env)
  const done = spawnSync(server, [command, ...argv], { stdio: "inherit", windowsHide: true, env })
  if (done.error) {
    process.stderr.write(`h7: cannot run h7-server (${server}): ${done.error.message} (set H7_SERVER)\n`)
    return 1
  }
  return done.status ?? 1
}
