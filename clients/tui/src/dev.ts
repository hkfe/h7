// `h7 dev ...`: runs `devtools/dev/dev.py` from an h7 checkout, which
// builds that checkout into a dev home of its own (`~/.h7-dev`) and reloads
// it as you edit. The checkout is `H7_CHECKOUT`, else the clone
// `python install.py` built this H7 from (`<home>/install.json`), else,
// when running from the sources, the repo they are in.

import { spawnSync } from "node:child_process"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"

import { h7Home } from "../../../protocol/ts/address"
import { findPython, repoTool } from "./plugin"

const SCRIPT = join("devtools", "dev", "dev.py")

/** The checkout's `dev.py`, or undefined. `fromSources` is the repo the
 * running sources are in (null: none). */
export function devScript(
  env: NodeJS.ProcessEnv = process.env,
  fromSources: string | null | undefined = repoTool(".."),
): string | undefined {
  const options: (string | null | undefined)[] = [env.H7_CHECKOUT, installedClone(h7Home(env)), fromSources]
  for (const root of options) {
    if (root && existsSync(join(root, SCRIPT))) return join(root, SCRIPT)
  }
  return undefined
}

function installedClone(home: string): string | undefined {
  try {
    const state = JSON.parse(readFileSync(join(home, "install.json"), "utf8")) as { clone?: unknown }
    return typeof state.clone === "string" ? state.clone : undefined
  } catch {
    return undefined
  }
}

/** Runs `h7 dev <argv>`; returns the exit code. */
export function runDev(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const script = devScript(env)
  if (!script) {
    process.stderr.write(
      "h7 dev needs an h7 checkout: run it from one with `python devtools/dev/dev.py`, or set H7_CHECKOUT\n",
    )
    return 1
  }
  const python = findPython(env.PATH ?? env.Path)
  if (!python) {
    process.stderr.write("h7 dev needs Python 3.9 or later (tried py -3, python3 and python)\n")
    return 1
  }
  // The dev home is its own: the real H7_HOME only says where to copy the
  // config from on the first run.
  const done = spawnSync(python.program, [...python.args, "-B", script, ...argv], { stdio: "inherit", env })
  if (done.error) {
    process.stderr.write(`h7: could not run ${python.program}: ${done.error.message}\n`)
    return 1
  }
  return done.status ?? 1
}
