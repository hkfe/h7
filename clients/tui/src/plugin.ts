// `h7 plugin <command>`: runs the Python install handler (`tools/h7pkg`),
// the same engine as `/plugin` in the server. Both find Python the same
// way: `py -3`, then `python3`, then `python` on PATH, trying the
// `WindowsApps` aliases last (Microsoft Store Python and the Python
// install manager live there, next to the stubs that only point to the
// Store and fail when run), and taking the first that runs and is
// Python 3.9 or later.
//
// Some commands need no Python and run h7-server instead (`serverArgs`):
// `reset-defaults` (the default plugins ship in h7-server), `new` and
// `check` (h7-server makes and checks plugin folders), `tools` (h7-server
// downloads the Luau toolchain), `dev` (loads a plugin folder you work on),
// `play` (a playground with fake-claude; it opens a window, see
// `makePlayground`), `pack` (a registry build), `publish` (the pull
// request to hkfe/h7), `consent` (an installed plugin's install prompt,
// asked on this terminal), and `install` and `update` (from the signed
// plugin index, its signatures checked, as `/plugins` installs).

import { spawnSync } from "node:child_process"
import { existsSync, lstatSync, statSync } from "node:fs"
import { delimiter, dirname, join } from "node:path"

import { runServer } from "./bug"
import { h7Home } from "./connection/address"
import { type Started, serverPath } from "./connection/start"

/** The ways to start Python, in the order they are tried (as in h7-server's pkg.rs). */
export const CANDIDATES: [string, string[]][] = [
  ["py", ["-3"]],
  ["python3", []],
  ["python", []],
]

export const NO_PYTHON =
  "h7 plugin needs Python 3.9 or later, and none was found (tried py -3, python3 and python). " +
  "Install it from https://www.python.org/downloads/ or the Microsoft Store and try again; " +
  "if it is installed, check that it is on PATH or that its app execution aliases are turned on in Windows settings. " +
  "The default plugins work without it, and so does `h7 plugin reset-defaults`."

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
 * The repo's `tools/<name>`, when running from the sources. Not in the
 * compiled `h7`: its own folder is Bun's embedded one (`/$bunfs/root`,
 * `B:\~BUN\root`), and the path would point at the user's disk.
 */
export function repoTool(name: string, dir = import.meta.dir): string | undefined {
  if (dir.startsWith("/$bunfs") || /^[A-Za-z]:[\\/]~BUN[\\/]/.test(dir)) return undefined
  return join(dir, "..", "..", "..", "tools", name)
}

/** `H7_PKG`, else `h7pkg` next to this executable, else (from the sources) the repo's `tools/h7pkg`. */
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

/** h7-server's arguments for `h7 plugin <argv>`, when h7-server runs it rather than h7pkg. */
export function serverArgs(argv: string[]): [string, ...string[]] | undefined {
  if (argv[0] === "reset-defaults") return ["seed", "--reset", ...argv.slice(1)]
  const server = ["new", "check", "tools", "dev", "pack", "publish", "consent", "install", "update"]
  if (server.includes(argv[0] ?? "")) return ["plugin", ...argv]
  if (argv[0] === "play" && !playOpensWindow(argv.slice(1))) return ["plugin", ...argv]
  return undefined
}

/** Where `h7-server plugin play --json` made a playground. */
export interface Playground {
  /** The folder it all is in: deleting it deletes the playground. */
  root: string
  home: string
  /** The chat folder, where fake-claude reads the scenario. */
  folder: string
  /** Its Claude config folder (CLAUDE_CONFIG_DIR): the user's own chats stay out. */
  claude: string
}

/**
 * Points `env` at playground `ground`: its home and its Claude config
 * folder, so the user's chats stay out. Returns the user's home, where a
 * crash is still recorded (the playground is deleted as h7 leaves).
 */
export function enterPlayground(ground: Playground, env: NodeJS.ProcessEnv = process.env): string {
  const own = h7Home(env)
  env.H7_HOME = ground.home
  env.CLAUDE_CONFIG_DIR = ground.claude
  return own
}

/** What ending a playground does, step by step (a test gives its own). */
export interface PlaygroundEnd {
  /** Asks its server to stop. */
  stop: () => Promise<{ code: number; text: string }>
  /** Whether a server still listens at its address. */
  listening: () => Promise<boolean>
  /**
   * Ends the server this window started if it still runs, and waits for
   * it: one that does not listen yet hears no stop, and would make the
   * home again once the folder is gone.
   */
  kill: () => Promise<void>
  /** Deletes the playground's folder; throws when it cannot. */
  remove: () => void
  sleep: (ms: number) => Promise<void>
  /** Tells the user, on stderr. */
  say: (text: string) => void
}

/**
 * Ends playground `ground` once its window closed: its server is stopped
 * and waited for (on Windows a file it or fake-claude still holds cannot
 * be deleted), then the folder is deleted, trying again for up to `waitMs`.
 * A folder that stays is said, with where it is.
 */
export async function endPlayground(ground: Playground, end: PlaygroundEnd, waitMs = 10_000): Promise<void> {
  const stopped = await end.stop()
  if (stopped.code !== 0 && stopped.text) end.say(stopped.text)
  for (let waited = 0; waited < waitMs && (await end.listening()); waited += 100) await end.sleep(100)
  await end.kill()
  let error: unknown
  for (let waited = 0; ; waited += 200) {
    try {
      end.remove()
      return
    } catch (e) {
      error = e
    }
    if (waited >= waitMs) break
    await end.sleep(200)
  }
  end.say(`h7: could not delete the playground at ${ground.root}: ${(error as Error).message}`)
}

/**
 * Kills `started` if it has not exited, then waits up to `waitMs` for it
 * to exit. Nothing started is nothing to do.
 */
export async function killStarted(
  started: Started | undefined,
  sleep: (ms: number) => Promise<void>,
  waitMs = 5_000,
): Promise<void> {
  if (!started || started.exited() !== undefined) return
  started.kill?.()
  for (let waited = 0; waited < waitMs && started.exited() === undefined; waited += 50) await sleep(50)
}

/**
 * `end`, run at most once however the playground ends (its window closes,
 * a crash, a failed start, a signal): later calls get the first one's run.
 */
export function once(end: () => Promise<void>): () => Promise<void> {
  let running: Promise<void> | undefined
  return () => (running ??= end())
}

/** The signals that end a playground, with their numbers (exit code 128 + it). */
const END_SIGNALS = [
  ["SIGHUP", 1],
  ["SIGINT", 2],
  ["SIGTERM", 15],
] as const

/**
 * On a hangup (the terminal closed), Ctrl+C before the window is up, or a
 * kill: ends the playground, then exits 128 + the signal's number.
 */
export function endOnSignals(
  end: () => Promise<void>,
  on: (signal: NodeJS.Signals, handler: () => void) => void,
  exit: (code: number) => void,
): void {
  for (const [signal, n] of END_SIGNALS) on(signal, () => void end().catch(() => {}).finally(() => exit(128 + n)))
}

/** Whether `h7 plugin play <argv>` opens a window: not to list the scenarios, record or show help. */
export function playOpensWindow(argv: string[]): boolean {
  return !argv.some((a) => a === "--list" || a === "--record" || a === "--help" || a === "-h")
}

/** The playground in `h7-server plugin play --json`'s first line, if it is one. */
export function parsePlayground(stdout: string): Playground | undefined {
  try {
    const made = JSON.parse(stdout.split("\n")[0] ?? "") as Partial<Record<keyof Playground, unknown>>
    const { root, home, folder, claude } = made
    const text = (v: unknown): v is string => typeof v === "string"
    if (text(root) && text(home) && text(folder) && text(claude)) return { root, home, folder, claude }
  } catch {}
  return undefined
}

/**
 * Makes a playground for `h7 plugin play <argv>`: where it is, or the exit
 * code. The plugin's check goes to this terminal.
 */
export function makePlayground(argv: string[], env: NodeJS.ProcessEnv = process.env): Playground | number {
  const server = serverPath(env)
  const done = spawnSync(server, ["plugin", "play", "--json", ...argv], {
    stdio: ["ignore", "pipe", "inherit"],
    encoding: "utf8",
    windowsHide: true,
    env,
  })
  if (done.error) {
    process.stderr.write(`h7: cannot run h7-server (${server}): ${done.error.message} (set H7_SERVER)\n`)
    return 1
  }
  if (done.status !== 0) return done.status ?? 1
  const ground = parsePlayground(done.stdout)
  if (!ground) {
    process.stderr.write("h7: h7-server made no playground\n")
    return 1
  }
  process.stdout.write(done.stdout.split("\n").slice(1).join("\n"))
  return ground
}

/** Runs `h7 plugin <argv>`; returns the exit code. Output goes to this terminal. */
export function runPlugin(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const server = serverPath(env)
  const args = serverArgs(argv)
  // H7_SERVER may be a bare name on PATH: spawn finds it, or says why not.
  if (args) return runServer(args[0], args.slice(1), env)
  const python = findPython(env.PATH ?? env.Path)
  if (!python) {
    process.stderr.write(`${NO_PYTHON}\n`)
    return 1
  }
  const handler = handlerPath(env)
  if (!handler) {
    process.stderr.write("h7: the plugin handler (h7pkg) is missing: it belongs next to h7, or set H7_PKG to its folder\n")
    return 1
  }
  // A home H7 never ran in gets its default plugins first, as at a server start.
  if (existsSync(server)) spawnSync(server, ["seed"], { stdio: "ignore", windowsHide: true, env })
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
  if (done.error) {
    process.stderr.write(`h7: could not run ${python.program}: ${done.error.message}\n`)
    return 1
  }
  return done.status ?? 1
}
