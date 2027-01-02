// The command line: `h7`, `h7 --resume [id]`, `h7 --continue`, `h7 stop [--when-idle]`,
// `h7 plugin <command>`, `h7 update [--check | --rollback]`, `h7 bug ...`,
// `h7 debug ...`, `h7 explain ...`, `h7 account ...`.

export type Args =
  | { kind: "run"; resume?: string; pick: boolean; continueNewest: boolean }
  | { kind: "stop"; whenIdle?: true; update?: string }
  | { kind: "plugin"; argv: string[] }
  | { kind: "update"; argv: string[] }
  | { kind: "bug"; argv: string[] }
  | { kind: "account"; argv: string[] }
  | { kind: "explain"; argv: string[] }
  | { kind: "debug"; argv: string[] }
  | { kind: "dev"; argv: string[] }
  | { kind: "version" }
  | { kind: "help" }

export const USAGE = `Chat with Claude Code in a terminal UI.

Usage: h7 [--resume [ID] | --continue]
       h7 stop [--when-idle]
       h7 plugin <list|install|update|pin|unpin|rollback|remove|reload|log|health|search|info|dev|fork> ...
       h7 update [--check | --rollback] [--channel NAME | --pr N] [--path]
       h7 bug [--list] [--crash ID] [--with-log] [--out FILE] [--issue | --public [--title T] [--yes]]
       h7 account <add|login|status|list|rename|default|folder|main|agreed|remove> ...
       h7 explain CODE | --list [OWNER | AREA] [--json]
       h7 debug [state | clients | view FILE | stats FILE | chrome FILE] [filters] [--out FILE]
       h7 dev [stop | status | logs | restart] [--name N] [--no-tui] [--no-watch]

  --resume [ID]   Continue a chat by its id; without an id, pick one
  -c, --continue  Continue the newest chat in this folder
  stop            Stop the H7 server; --when-idle: once no thread runs a turn or waits for you
  plugin          Find, install, update and remove plugins, or run one from a folder (h7 plugin help)
  update          Update H7 (from its clone, or from GitHub releases); h7 update -h
  bug             Write a scrubbed bug report to a file you can read; nothing is sent
                  (--public: then file its short sections as a public issue on hkfe/h7)
  account         Stay signed in to several accounts of a provider (h7 account help)
  explain         Say what an error code means and what to do about it
  debug           Watch what the H7 server does, live (h7 debug --help)
  dev             Run your h7 checkout in a dev home, reloading it as you edit
  -V, --version   Print the version`

export function parseArgs(argv: string[]): Args {
  if (argv[0] === "plugin") return { kind: "plugin", argv: argv.slice(1) }
  if (argv[0] === "update") return { kind: "update", argv: argv.slice(1) }
  if (argv[0] === "bug") return { kind: "bug", argv: argv.slice(1) }
  if (argv[0] === "account") return { kind: "account", argv: argv.slice(1) }
  if (argv[0] === "explain") return { kind: "explain", argv: argv.slice(1) }
  if (argv[0] === "debug") return { kind: "debug", argv: argv.slice(1) }
  if (argv[0] === "dev") return { kind: "dev", argv: argv.slice(1) }
  if (argv[0] === "stop" && argv.length > 1) return parseStop(argv.slice(1))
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

/** `h7 stop --when-idle [--update VERSION]`: `h7 update` names the version it waits to switch to. */
function parseStop(argv: string[]): Args {
  const stop: { kind: "stop"; whenIdle?: true; update?: string } = { kind: "stop" }
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (arg === "--when-idle") stop.whenIdle = true
    else if (arg === "--update") {
      const version = argv[++i]
      if (version === undefined || version.startsWith("-")) throw new Error("--update takes a version")
      stop.update = version
    } else throw new Error(`unknown argument: ${arg}`)
  }
  if (stop.update !== undefined && !stop.whenIdle) throw new Error("--update goes with --when-idle")
  return stop
}
