// `h7 web [--port N] [--open]`: the web client's gateway. The TUI's `h7`
// loads the built file (dist/gateway.js, web/gateway.js beside h7) at run
// time and calls `main(argv)`; see docs/design/web-client.md.

import { existsSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

import { h7Home, serverAddress, serverKey } from "../../../protocol/ts/address.ts"
import { serverPath } from "../../../protocol/ts/start.ts"
import { startGateway } from "./gateway.ts"
import { openBrowser } from "./open.ts"

export const USAGE = `Use H7 in your browser: serves the web client on 127.0.0.1 and prints its link.

Usage: h7 web [--port N] [--open]

  --port N   Listen on port N (default: 7700, else the first free of 7701 to 7709)
  --open     Open the link in your default browser
  -h, --help Print this

The link holds a token made for this run: anyone with it can use your H7.
Ctrl+C stops it.`

export interface WebArgs {
  port?: number
  open: boolean
  help: boolean
}

export function parseWebArgs(argv: string[]): WebArgs {
  const args: WebArgs = { open: false, help: false }
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (arg === "--open") args.open = true
    else if (arg === "--help" || arg === "-h") args.help = true
    else if (arg === "--port" || arg.startsWith("--port=")) {
      const value = arg === "--port" ? argv[++i] : arg.slice("--port=".length)
      const port = Number(value)
      if (value === undefined || !/^\d+$/.test(value) || port < 1 || port > 65535) {
        throw new Error("--port takes a port number from 1 to 65535")
      }
      args.port = port
    } else throw new Error(`unknown argument: ${arg} (h7 web --help)`)
  }
  return args
}

/** The built app beside this file (dist/app/ or web/app/), or, run from source, clients/web/dist/app/. */
export function appRoot(here = dirname(fileURLToPath(import.meta.url))): string {
  const beside = join(here, "app")
  return existsSync(beside) ? beside : join(here, "..", "dist", "app")
}

export interface MainContext {
  /** The H7 version (the TUI's CLIENT_VERSION). */
  version?: string
  env?: NodeJS.ProcessEnv
  cwd?: string
  out?: (line: string) => void
  err?: (line: string) => void
  /** Resolves when the gateway should stop; by default Ctrl+C or SIGTERM. */
  until?: Promise<unknown>
  /** Opens the link; may return what to do once the gateway stopped (delete the redirect file). */
  open?: (url: string) => void | (() => void)
}

function signalled(): Promise<string> {
  return new Promise((resolve) => {
    const signals: NodeJS.Signals[] = process.platform === "win32" ? ["SIGINT", "SIGBREAK"] : ["SIGINT", "SIGTERM", "SIGHUP"]
    const on = (signal: string) => {
      for (const s of signals) process.removeListener(s, on)
      resolve(signal)
    }
    for (const s of signals) process.on(s, on)
  })
}

/** Runs `h7 web`; resolves with the exit code once it stopped. */
export async function main(argv: string[], context: MainContext = {}): Promise<number> {
  const out = context.out ?? ((line: string) => void process.stdout.write(`${line}\n`))
  const err = context.err ?? ((line: string) => void process.stderr.write(`${line}\n`))
  let args: WebArgs
  try {
    args = parseWebArgs(argv)
  } catch (error) {
    err(`h7 web: ${(error as Error).message}`)
    return 2
  }
  if (args.help) {
    out(USAGE)
    return 0
  }
  const env = context.env ?? process.env
  const home = h7Home(env)
  let gateway
  try {
    gateway = await startGateway({
      port: args.port,
      root: appRoot(),
      cwd: context.cwd ?? process.cwd(),
      version: context.version ?? "dev",
      address: serverAddress(home),
      // Only our own server is used: the pipe's name can be taken by another user.
      key: serverKey(home),
      starting: { server: serverPath(env), log: join(home, "server.log") },
      say: err,
    })
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code
    if (code === "EADDRINUSE" && args.port !== undefined) {
      err(`h7 web: port ${args.port} is in use; pick another with --port N, or leave --port out`)
    } else if (code === "EACCES" && args.port !== undefined) {
      err(`h7 web: may not listen on port ${args.port}; pick another with --port N`)
    } else {
      err(`h7 web: ${(error as Error).message}`)
    }
    return 1
  }
  out(`H7 web: ${gateway.url}`)
  const opened = args.open ? (context.open ?? ((url: string) => openBrowser(url, err)))(gateway.url) : undefined
  await (context.until ?? signalled())
  await gateway.close()
  if (typeof opened === "function") opened()
  return 0
}
