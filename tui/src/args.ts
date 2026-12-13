// The command line: `h7`, `h7 --resume [id]`, `h7 --continue`, `h7 stop`.

export type Args =
  | { kind: "run"; resume?: string; pick: boolean; continueNewest: boolean }
  | { kind: "stop" }
  | { kind: "version" }
  | { kind: "help" }

export const USAGE = `Chat with Claude Code in a terminal UI.

Usage: h7 [--resume [ID] | --continue]
       h7 stop

  --resume [ID]   Continue a chat by its id; without an id, pick one
  -c, --continue  Continue the newest chat in this folder
  stop            Stop the H7 server
  -V, --version   Print the version`

export function parseArgs(argv: string[]): Args {
  const run = { kind: "run" as const, pick: false, continueNewest: false, resume: undefined as string | undefined }
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (arg === "stop" && argv.length === 1) return { kind: "stop" }
    if (arg === "--version" || arg === "-V") return { kind: "version" }
    if (arg === "--help" || arg === "-h") return { kind: "help" }
    if (arg === "--continue" || arg === "-c") run.continueNewest = true
    else if (arg.startsWith("--resume=")) run.resume = arg.slice("--resume=".length)
    else if (arg === "--resume") {
      const next = argv[i + 1]
      if (next !== undefined && !next.startsWith("-")) {
        run.resume = next
        i++
      } else run.pick = true
    } else throw new Error(`unknown argument: ${arg}`)
  }
  if (run.resume === "") {
    run.resume = undefined
    run.pick = true
  }
  return run
}
