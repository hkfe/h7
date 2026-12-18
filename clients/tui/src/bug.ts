// `h7 bug ...`: h7-server writes the report (`h7-server bug`), scrubbed
// with the core scrubber; nothing is sent anywhere.

import { spawnSync } from "node:child_process"
import { existsSync } from "node:fs"

import { serverPath } from "./connection/start"

export function runBug(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const server = serverPath(env)
  if (!existsSync(server)) {
    process.stderr.write(`h7: h7-server not found at ${server} (set H7_SERVER)\n`)
    return 1
  }
  const done = spawnSync(server, ["bug", ...argv], { stdio: "inherit", windowsHide: true, env })
  return done.status ?? 1
}
