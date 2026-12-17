// `h7 update [--check | --rollback]`: runs the Python updater
// (`tools/h7up`), found and started the way `h7 plugin` runs h7pkg. It
// updates an H7 that `python install.py` installed: it fetches the clone,
// fast-forwards, builds into `<home>/versions/`, stops the server with
// `h7 stop` and switches `<home>/bin` to the new version.

import { spawnSync } from "node:child_process"
import { existsSync } from "node:fs"
import { dirname, join } from "node:path"

import { h7Home } from "./connection/address"
import { findPython } from "./plugin"

export const NO_PYTHON_UPDATE =
  "h7 update needs Python 3.9 or later, and none was found (tried py -3, python3 and python). " +
  "Install it from https://www.python.org/downloads/ and try again."

/** `H7_UP`, else `h7up` next to this executable, else the repo's `tools/h7up`. */
export function updaterPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string | undefined {
  const options = [env.H7_UP, join(dirname(exe), "h7up"), join(import.meta.dir, "..", "..", "tools", "h7up")]
  return options.find((dir) => dir && existsSync(join(dir, "__main__.py")))
}

/** Runs `h7 update <argv>`; returns the exit code. Output goes to this terminal. */
export function runUpdate(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const python = findPython(env.PATH ?? env.Path)
  if (!python) {
    process.stderr.write(`${NO_PYTHON_UPDATE}\n`)
    return 1
  }
  const updater = updaterPath(env)
  if (!updater) {
    process.stderr.write("h7: the updater (h7up) is missing: it belongs next to h7, or set H7_UP to its folder\n")
    return 1
  }
  const done = spawnSync(python.program, [...python.args, "-I", "-B", updater, "update", ...argv], {
    stdio: "inherit",
    windowsHide: true,
    env: { ...env, H7_HOME: h7Home(env), PYTHONDONTWRITEBYTECODE: "1" },
  })
  if (done.error) {
    process.stderr.write(`h7: could not run ${python.program}: ${done.error.message}\n`)
    return 1
  }
  return done.status ?? 1
}
