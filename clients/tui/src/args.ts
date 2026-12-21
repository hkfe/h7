// The command line: `h7`, `h7 --resume [id]`, `h7 --continue`, `h7 stop`,
// `h7 plugin <command>`, `h7 update [--check | --rollback]`, `h7 bug ...`,
// `h7 debug ...`, `h7 web ...`.

export type Args =
  | { kind: "run"; resume?: string; pick: boolean; continueNewest: boolean }
  | { kind: "stop" }
  | { kind: "plugin"; argv: string[] }
  | { kind: "update"; argv: string[] }
  | { kind: "bug"; argv: string[] }
  | { kind: "debug"; argv: string[] }
  | { kind: "dev"; argv: string[] }
  | { kind: "web"; argv: string[] }
  | { kind: "version" }
  | { kind: "help" }

export const USAGE = `Chat with Claude Code in a terminal UI.

Usage: h7 [--resume [ID] | --continue]
       h7 stop
       h7 plugin <search|info|install|update|remove|list|reset-defaults> ...
       h7 update [--check | --rollback] [--channel NAME | --pr N] [--path]
       h7 bug [--list] [--crash ID] [--with-log] [--out FILE] [--issue]
       h7 debug [state | clients | view FILE] [filters] [--out FILE]
       h7 dev [stop | status | logs | restart] [--name N] [--no-tui] [--no-watch]
       h7 web [--port N] [--open]

  --resume [ID]   Continue a chat by its id; without an id, pick one
  -c, --continue  Continue the newest chat in this folder
  stop            Stop the H7 server
  plugin          Find, install, update and remove plugins (h7 plugin help)
  update          Update H7 (from its clone, or from GitHub releases); h7 update -h
  bug             Write a scrubbed bug report to a file you can read; nothing is sent
  debug           Watch what the H7 server does, live (h7 debug --help)
  dev             Run your h7 checkout in a dev home, reloading it as you edit
  web             Use H7 in your browser: serves the web client on 127.0.0.1
  -V, --version   Print the version`

export function parseArgs(argv: string[]): Args {
  if (argv[0] === "plugin") return { kind: "plugin", argv: argv.slice(1) }
  if (argv[0] === "update") return { kind: "update", argv: argv.slice(1) }
  if (argv[0] === "bug") return { kind: "bug", argv: argv.slice(1) }
  if (argv[0] === "debug") return { kind: "debug", argv: argv.slice(1) }
  if (argv[0] === "dev") return { kind: "dev", argv: argv.slice(1) }
  if (argv[0] === "web") return { kind: "web", argv: argv.slice(1) }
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
