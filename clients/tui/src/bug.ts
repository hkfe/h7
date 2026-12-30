// `h7 bug ...`: h7-server writes the report (`h7-server bug`), scrubbed
// with the core scrubber; nothing is sent anywhere. `h7 debug ...` is
// `h7-server debug ...` the same way.

import { spawnSync } from "node:child_process"

import { serverPath } from "./connection/start"

export function runBug(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  return runServer("bug", argv, env)
}

/**
 * `h7 account ...`. A Ctrl-C belongs to the provider's login that runs in
 * this terminal: h7-server says how it ended, so this process must not end
 * first.
 */
export function runAccount(argv: string[], env: NodeJS.ProcessEnv = process.env): number {
  const stay = () => {}
  process.on("SIGINT", stay)
  try {
    return runServer("account", argv, env)
  } finally {
    process.off("SIGINT", stay)
  }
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
