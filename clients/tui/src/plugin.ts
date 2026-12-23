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
// `check` (h7-server makes and checks plugin folders), and `tools`
// (h7-server downloads the Luau toolchain).

import { spawnSync } from "node:child_process"
import { existsSync, lstatSync, statSync } from "node:fs"
import { delimiter, dirname, join } from "node:path"

import { runServer } from "./bug"
import { h7Home } from "./connection/address"
import { serverPath } from "./connection/start"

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
  if (argv[0] === "new" || argv[0] === "check" || argv[0] === "tools") return ["plugin", ...argv]
  return undefined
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
