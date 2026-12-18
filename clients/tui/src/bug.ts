// `h7 bug ...`: h7-server writes the report (`h7-server bug`), scrubbed
// with the core scrubber; nothing is sent anywhere.

import { spawnSync } from "node:child_process"

import { serverPath } from "./connection/start"

export function runBug(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const server = serverPath(env)
  const done = spawnSync(server, ["bug", ...argv], { stdio: "inherit", windowsHide: true, env })
  if (done.error) {
    process.stderr.write(`h7: cannot run h7-server (${server}): ${done.error.message} (set H7_SERVER)\n`)
    return 1
  }
  return done.status ?? 1
}
