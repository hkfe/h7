// `h7 explain ...`: what an error code means, from the h7-server binary
// (`h7-server explain ...`); no server needs to run.

import { runServer } from "./bug"

type Run = (command: string, argv: string[], env: NodeJS.ProcessEnv) => number

/** Runs `h7-server explain ...argv`; its exit code (2 for a code nobody knows). */
export function runExplain(argv: string[], env: NodeJS.ProcessEnv = process.env, run: Run = runServer): number {
  return run("explain", argv, env)
}
