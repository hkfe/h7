// `h7 plugin <command>`. On H7 0.6 the server manages plugins (its plugins
// service): `list`, `install`, `update`, `pin`, `unpin`, `rollback`, `remove`,
// `reload`, `log` and `health` run `/plugin <command>` over this window's link
// to the home's server, as in a window, and an install's question is asked on this terminal
// (`runOnServer`). `search` and `info` read the registry with the Python
// handler (`packaging/h7pkg`), which finds Python as `/plugin` in 0.5 did:
// `py -3`, then `python3`, then `python` on PATH, trying the `WindowsApps`
// aliases last (Microsoft Store Python and the Python install manager live
// there, next to the stubs that only point to the Store and fail when run),
// and taking the first that runs and is Python 3.9 or later.
//
// `dev` loads a plugin folder into the home's server for as long as it
// runs (`plugin_dev.ts`). `fork` copies an installed plugin into a folder
// (h7-server does the copy), then runs that folder as `dev` does.
//
// 0.5's plugin authoring and seeding commands (`reset-defaults`, `new`,
// `check`, `tools`, `play`, `pack`, `publish`, `consent`) ran the 0.5
// h7-server; H7 0.6.0 has no server side for them, so they say so.

import { spawnSync } from "node:child_process"
import { existsSync, lstatSync, statSync } from "node:fs"
import { delimiter, dirname, join } from "node:path"

import { createInterface } from "node:readline/promises"

import { Codes } from "@h7/client"

import { h7Home } from "./connection/address"
import type { Request, UiMessage } from "./connection/port"
import { h7Code, linkClosed } from "./connection/sdk/errors"
import { serverPath } from "./connection/start"
import { childStatus, fail, failedStatus } from "./exit"
import { type DevDeps, runDev, runFork } from "./plugin_dev"

/** The ways to start Python, in the order they are tried (as in h7-server's pkg.rs). */
export const CANDIDATES: [string, string[]][] = [
  ["py", ["-3"]],
  ["python3", []],
  ["python", []],
]

export const NO_PYTHON =
  "h7: h7 plugin needs Python 3.9 or later, and none was found (tried py -3, python3 and python). " +
  "It is at https://www.python.org/downloads/ or in the Microsoft Store; " +
  "if it is installed, check that it is on PATH or that its app execution aliases are turned on in Windows settings. " +
  "Only `h7 plugin search` and `h7 plugin info` need it"

export interface Python {
  program: string
  args: string[]
}

/** A file, or an app execution alias (a reparse point a plain stat may fail to open). */
function isFile(path: string): boolean {
  try {
    return statSync(path).isFile()
  } catch {
    try {
      return !lstatSync(path).isDirectory()
    } catch {
      return false
    }
  }
}

/** In a `WindowsApps` folder, where Windows keeps app execution aliases. */
function windowsApps(path: string): boolean {
  return path.split(/[\\/]/).some((part) => part.toLowerCase() === "windowsapps")
}

/**
 * Every candidate on `path`, in order, with the `WindowsApps` aliases after
 * all the others: they may be real installs (Microsoft Store Python, the
 * Python install manager) or stubs, which `works` turns down because they
 * exit with an error.
 */
export function candidates(path: string | undefined, platform = process.platform): Python[] {
  const dirs = (path ?? "").split(platform === "win32" ? ";" : delimiter).filter((d) => d.length > 0)
  const suffix = platform === "win32" ? ".exe" : ""
  const found: Python[] = []
  const aliases: Python[] = []
  for (const [name, args] of CANDIDATES) {
    const hits = dirs.map((d) => join(d, name + suffix)).filter(isFile)
    const hit = hits.find((p) => !windowsApps(p))
    if (hit) found.push({ program: hit, args })
    else if (hits[0]) aliases.push({ program: hits[0], args })
  }
  return [...found, ...aliases]
}

function works(python: Python): boolean {
  const check = "import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)"
  const done = spawnSync(python.program, [...python.args, "-c", check], { stdio: "ignore", windowsHide: true })
  return done.status === 0
}

export function findPython(path = process.env.PATH ?? process.env.Path): Python | undefined {
  return candidates(path).find(works)
}

/**
 * The repo's `packaging/<name>`, when running from the sources. Not in the
 * compiled `h7`: its own folder is Bun's embedded one (`/$bunfs/root`,
 * `B:\~BUN\root`), and the path would point at the user's disk.
 */
export function repoTool(name: string, dir = import.meta.dir): string | undefined {
  if (dir.startsWith("/$bunfs") || /^[A-Za-z]:[\\/]~BUN[\\/]/.test(dir)) return undefined
  return join(dir, "..", "..", "..", "packaging", name)
}

/** `H7_PKG`, else `h7pkg` next to this executable, else (from the sources) the repo's `packaging/h7pkg`. */
export function handlerPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string | undefined {
  const options = [env.H7_PKG, join(dirname(exe), "h7pkg"), repoTool("h7pkg")]
  return options.find((dir) => dir && existsSync(join(dir, "__main__.py")))
}

/** The server's version, for the handler's `min_h7` check. */
function serverVersion(server: string): string | undefined {
  if (!existsSync(server)) return undefined
  const done = spawnSync(server, ["--version"], { encoding: "utf8", windowsHide: true })
  return done.status === 0 ? done.stdout.trim().split(/\s+/).pop() : undefined
}

/** `h7 plugin` commands the H7 0.6 server runs: `/plugin <command>` over the link. */
export const SERVER_VERBS: readonly string[] = ["list", "install", "update", "pin", "unpin", "rollback", "remove", "reload", "log", "health"]
/** `h7 plugin` commands the Python handler runs: registry reads, no server. */
export const PKG_VERBS: readonly string[] = ["search", "info"]
/** `h7 plugin` commands the h7-server binary runs itself (`h7-server plugin <command>`), with no server running. */
export const CLI_VERBS: readonly string[] = ["test", "dry-run", "new", "check", "types", "pack", "publish", "defaults"]

export const PLUGIN_USAGE = `usage: h7 plugin list | install <name> [version] | update [name] | pin <name> [version] | unpin <name>
       h7 plugin rollback <name> | remove <name> | reload <name> | log <name> [lines] | health [name]
       h7 plugin search <words> | info <name>
       h7 plugin dev [dir] | fork <name> [dir]
       h7 plugin test [dir] [--json] [-k <text>] | dry-run [dir] [--json]
       h7 plugin new <name> [--dir <parent>] | check [--json] [--strict] [dir...] | types [dir]
       h7 plugin pack [dir] [--out <dir>] [--json] | publish [dir] --dry-run [--out <dir>]
       h7 plugin defaults [--json] | reset-defaults [name...]`

/** 0.5 `h7 plugin` commands H7 0.6.0 does not have, and what to use instead. */
export const REPLACED: Readonly<Record<string, string>> = {
  tools: "h7 plugin check runs no Luau tools in 0.6, so there is nothing to install",
  play: "h7 plugin test runs a plugin's specs; there is no playground in 0.6",
  consent: "h7 plugin install <name> asks for what the plugin needs, on this terminal or in a window",
  migrate: "run h7-server plugin migrate <folder> to move a schema 3 plugin to schema 4",
}

/** What `h7 plugin <verb>` says for a 0.5 command H7 0.6.0 does not have. */
export function notIn06(verb: string): string {
  const instead = REPLACED[verb]
  return instead === undefined
    ? `h7 plugin ${verb} is not a command.\n${PLUGIN_USAGE}`
    : `h7 plugin ${verb} is not in H7 0.6.0: ${instead}.`
}

/** The link `h7 plugin` runs `/plugin` over (an SdkServer; tests give fakes). */
export interface PluginLink {
  request(r: Request): Promise<unknown>
  onUi(handler: (message: UiMessage) => void): void
  close(): void
}

export interface PluginDeps {
  env?: NodeJS.ProcessEnv
  /** What `h7 plugin dev` uses (tests give fakes). */
  dev?: DevDeps
  /** Links to the home's server as the command line's client (`tui-1-cli`), starting it when none runs. */
  open?: (home: string, env: NodeJS.ProcessEnv) => Promise<PluginLink>
  /** Asks a question on this terminal: the chosen option's index, or null (no answer here). */
  ask?: (question: string, options: string[], signal: AbortSignal) => Promise<number | null>
  out?: (text: string) => void
  err?: (text: string) => void
  /** Runs a program on this terminal: its exit code (tests give a fake). */
  run?: (program: string, args: string[], env: NodeJS.ProcessEnv) => number
  /** Finds Python (tests give a fake). */
  findPython?: (path: string | undefined) => Python | undefined
}

/** Runs `program` with this terminal's input and output: its exit code (130 after Ctrl+C), or the error that stopped it starting. */
function runHere(program: string, args: string[], env: NodeJS.ProcessEnv): number {
  const done = spawnSync(program, args, { stdio: "inherit", windowsHide: true, env })
  if (done.error) throw done.error
  return childStatus(done)
}

/** `h7 plugin <verb> ...` as `h7-server plugin <verb> ...`: the server binary runs it, no server needs to run. Returns the exit code. */
export function runServerCli(argv: string[], env: NodeJS.ProcessEnv = process.env, deps: PluginDeps = {}): number {
  const server = serverPath(env)
  const run = deps.run ?? runHere
  try {
    return run(server, ["plugin", ...argv], { ...env, H7_HOME: h7Home(env) })
  } catch (error) {
    return fail(Codes.CLIENT_SPAWN_FAILED, `h7: could not run ${server}: ${(error as Error).message} (set H7_SERVER to the h7-server binary)`, deps.err)
  }
}

/** Asks on this terminal; with no terminal there is no one to ask here. */
async function askHere(question: string, options: string[], signal: AbortSignal): Promise<number | null> {
  if (!process.stdin.isTTY) return null
  const rl = createInterface({ input: process.stdin, output: process.stderr })
  try {
    const choices = options.map((o, i) => `${i + 1}) ${o}`).join("  ")
    for (;;) {
      const answer = (await rl.question(`${question}\n${choices}\n> `, { signal })).trim().toLowerCase()
      const n = Number.parseInt(answer, 10)
      if (n >= 1 && n <= options.length) return n - 1
      const named = options.findIndex((o) => o.toLowerCase() === answer)
      if (named >= 0) return named
    }
  } catch {
    // Answered somewhere else, or the terminal closed.
    return null
  } finally {
    rl.close()
  }
}

/**
 * `h7 plugin <verb> ...` on the home's H7 0.6 server: runs `/plugin <verb>
 * ...` as the command line's own client, `tui-1-cli` beside the window
 * `tui-1`, so an open window keeps its link (starting the server when none runs),
 * prints what it says, and asks a plugin install's question here (a window
 * may answer it too: the first answer wins). Returns the exit code.
 */
export async function runOnServer(argv: string[], deps: PluginDeps = {}): Promise<number> {
  const env = deps.env ?? process.env
  const out = deps.out ?? ((text: string) => void process.stdout.write(`${text}\n`))
  const err = deps.err ?? ((text: string) => void process.stderr.write(`${text}\n`))
  const home = h7Home(env)
  const open =
    deps.open ??
    (async (h: string, e: NodeJS.ProcessEnv) => {
      const sdk = await import("./connection/sdk/identity")
      const log = join(h, "server.log")
      // As the command line's own client, so an open window keeps its link;
      // as the window on a server that reads clients.toml only at start.
      try {
        return await sdk.openSdk(h, { env: sdk.cliEnv(e), log, maxRedials: 0 })
      } catch (error) {
        if (!sdk.refusedUnpaired(error)) throw error
        return sdk.openSdk(h, { env: e, log, maxRedials: 0 })
      }
    })
  const ask = deps.ask ?? askHere
  let link: PluginLink
  try {
    link = await open(home, env)
  } catch (error) {
    err(`h7: cannot reach h7-server: ${(error as Error).message}`)
    return failedStatus(error)
  }
  const asking = new Map<string, AbortController>()
  link.onUi((m) => {
    const piece = m.piece
    // What /plugin says comes as the command's reply (contract spec 5.2).
    if (piece.kind === "reply") return out(piece.text)
    // Only a service's prompt (a plugin install's question), not a thread's.
    if (piece.kind === "pick" && /\/svc\/[^/]+\/prompt\//.test(m.ui_id)) {
      const stop = new AbortController()
      asking.set(m.ui_id, stop)
      void ask(
        piece.title,
        piece.options.map((o) => o.label),
        stop.signal,
      ).then((value) => {
        asking.delete(m.ui_id)
        if (value === null) {
          if (!stop.signal.aborted) err("h7: answer it in an H7 window: this terminal cannot ask")
          return
        }
        link.request({ type: "ui.reply", ui_id: m.ui_id, value } as Request).catch((e) => err(`h7: ${(e as Error).message}`))
      })
      return
    }
    if (piece.kind === "answered") asking.get(piece.ui_id)?.abort()
  })
  try {
    const ran = (await link.request({ type: "command.run", cwd: process.cwd(), name: "plugin", args: argv.join(" ") } as Request)) as { handled?: boolean }
    if (ran.handled === false) {
      err("h7: this h7-server has no /plugin command")
      return 1
    }
    return 0
  } catch (error) {
    if (linkClosed(error)) {
      err("h7: the link to h7-server closed before /plugin finished (did the server stop?): see server.log, or run /plugin in an H7 window")
      return failedStatus(error)
    }
    const code = h7Code(error)
    err(`h7: ${(error as Error).message}${code === undefined ? "" : ` [${code}]`}`)
    // A coded failure exits with its class's status (error codes spec 16).
    return failedStatus(error)
  } finally {
    for (const stop of asking.values()) stop.abort()
    link.close()
  }
}

/** Runs `h7 plugin <argv>`; returns the exit code. Output goes to this terminal. */
export async function runPlugin(argv: string[], env: NodeJS.ProcessEnv = process.env, deps: PluginDeps = {}): Promise<number> {
  const verb = argv[0]
  if (verb === undefined || verb === "help" || verb === "--help" || verb === "-h") {
    ;(deps.out ?? console.log)(PLUGIN_USAGE)
    return 0
  }
  if (verb === "dev") return runDev(argv.slice(1), { env, ...(deps.out ? { out: deps.out } : {}), ...(deps.err ? { err: deps.err } : {}), ...deps.dev })
  if (verb === "fork") {
    const copy = (name: string, dir: string, home: string) => runServerCli(["fork", name, dir, "--home", home], env, deps)
    return runFork(argv.slice(1), { env, ...(deps.out ? { out: deps.out } : {}), ...(deps.err ? { err: deps.err } : {}), ...deps.dev, copy })
  }
  if (SERVER_VERBS.includes(verb)) return runOnServer(argv, { env, ...deps })
  if (CLI_VERBS.includes(verb)) return runServerCli(argv, env, deps)
  // 0.5's reset-defaults: the 0.6 server's `plugin defaults --reset`.
  if (verb === "reset-defaults") return runServerCli(["defaults", "--reset", ...argv.slice(1)], env, deps)
  if (!PKG_VERBS.includes(verb)) {
    ;(deps.err ?? ((t: string) => void process.stderr.write(`${t}\n`)))(notIn06(verb))
    return 1
  }
  const server = serverPath(env)
  const python = (deps.findPython ?? findPython)(env.PATH ?? env.Path)
  if (!python) return fail(Codes.CLIENT_NO_PYTHON, NO_PYTHON, deps.err)
  const handler = handlerPath(env)
  if (!handler) return fail(Codes.CLIENT_NO_UPDATER, "h7: the plugin handler (h7pkg) is missing: it belongs next to h7, or set H7_PKG to its folder", deps.err)
  const version = serverVersion(server)
  const done = spawnSync(python.program, [...python.args, "-I", "-B", handler, ...argv], {
    stdio: "inherit",
    windowsHide: true,
    env: {
      ...env,
      H7_HOME: h7Home(env),
      H7_SERVER: server,
      ...(version ? { H7_VERSION: version } : {}),
      PYTHONDONTWRITEBYTECODE: "1",
    },
  })
  if (done.error) return fail(Codes.CLIENT_SPAWN_FAILED, `h7: could not run ${python.program}: ${done.error.message}`, deps.err)
  return childStatus(done)
}
