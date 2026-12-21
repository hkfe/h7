// `h7 update [--check | --rollback] [--channel NAME | --pr N] [--path]`: runs the Python
// updater (`tools/h7up`), found and started the way `h7 plugin` runs h7pkg.
// An H7 that `python install.py` installed is rebuilt from its clone; one
// unpacked from a release archive gets the latest GitHub release (checked
// against SHA256SUMS). Either way the new version goes into
// `<home>/versions/`, the server is stopped with `h7 stop` and
// `<home>/bin` switches to it. `H7_UPDATE_EXE` tells the updater which h7
// runs, so it can adopt an unpacked archive.

import { spawnSync } from "node:child_process"
import { existsSync } from "node:fs"
import { dirname, join } from "node:path"

import { h7Home } from "../../../protocol/ts/address"
import { findPython, repoTool } from "./plugin"

export const NO_PYTHON_UPDATE =
  "h7 update needs Python 3.9 or later, and none was found (tried py -3, python3 and python). " +
  "Install it from https://www.python.org/downloads/ and try again."

/** `H7_UP`, else `h7up` next to this executable, else (from the sources) the repo's `tools/h7up`. */
export function updaterPath(env: NodeJS.ProcessEnv = process.env, exe = process.execPath): string | undefined {
  const options = [env.H7_UP, join(dirname(exe), "h7up"), repoTool("h7up")]
  return options.find((dir) => dir && existsSync(join(dir, "__main__.py")))
}

/** Runs `h7 update <argv>`; returns the exit code. Output goes to this terminal. */
export function runUpdate(argv: string[], env: NodeJS.ProcessEnv = process.env, exe = process.execPath): number {
  const python = findPython(env.PATH ?? env.Path)
  if (!python) {
    process.stderr.write(`${NO_PYTHON_UPDATE}\n`)
    return 1
  }
  const updater = updaterPath(env, exe)
  if (!updater) {
    process.stderr.write("h7: the updater (h7up) is missing: it belongs next to h7, or set H7_UP to its folder\n")
    return 1
  }
  const done = spawnSync(python.program, [...python.args, "-I", "-B", updater, "update", ...argv], {
    stdio: "inherit",
    windowsHide: true,
    env: { ...env, H7_HOME: h7Home(env), H7_UPDATE_EXE: exe, PYTHONDONTWRITEBYTECODE: "1" },
  })
  if (done.error) {
    process.stderr.write(`h7: could not run ${python.program}: ${done.error.message}\n`)
    return 1
  }
  return done.status ?? 1
}
