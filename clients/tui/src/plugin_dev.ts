// `h7 plugin dev [dir]` (plugin API v3 16.1): loads a plugin folder into
// the home's server for as long as the command runs. It adds the folder
// with `plugins.dev_add`, as the command line's own client (`tui-1-cli`,
// paired with CLI_TOOLS: only it holds `plugins:dev`), and stays attached.
// The server reloads the plugin 200 ms after each save; this prints what
// each reload did: the state when it changes (running, waiting, broken
// with its code, stopped with its problem) and every new line of the
// plugin's log, where the server writes the check results, why it loaded,
// the plugin's own lines, its faults and its refusals. Ctrl+C takes the
// folder out again (`plugins.dev_remove`) and exits 0.
//
// The log is read only while the plugin runs, waits or is broken:
// `plugins.log` revives a stopped plugin, and a dev loop must not restart
// a plugin that keeps failing. Its lines from before the stop show once it
// runs again.

import { join, resolve } from "node:path"

import { h7Home } from "./connection/address"
import { h7Code, linkClosed } from "./connection/sdk/errors"
import { failedStatus } from "./exit"

/** How often the plugin's state and log are read. */
export const POLL_MS = 250

export const DEV_USAGE = "usage: h7 plugin dev [dir]"

/** One plugin as `plugins.list` gives it, the parts this command shows. */
export interface DevPlugin {
  status: string
  code: string
  message: string
  next: string
}

/** One line of a plugin's log; `at` tells two lines with the same words apart. */
export interface DevLine {
  at: string
  level: string
  text: string
}

/** The calls `h7 plugin dev` makes (tests give fakes). */
export interface DevLink {
  /** plugins.dev_add: the plugin's name. */
  add(dir: string): Promise<string>
  /** plugins.dev_remove. */
  remove(dir: string): Promise<void>
  /** The plugin in plugins.list, or undefined when it is not listed. */
  info(name: string): Promise<DevPlugin | undefined>
  /** plugins.log, oldest first. */
  log(name: string): Promise<DevLine[]>
  close(): void
}

export interface DevDeps {
  env?: NodeJS.ProcessEnv
  cwd?: string
  out?: (text: string) => void
  err?: (text: string) => void
  /** Links to the home's server as the command line's client, starting it when none runs. */
  open?: (home: string, env: NodeJS.ProcessEnv) => Promise<DevLink>
  /** Settles when the person stops the command (Ctrl+C). */
  stopped?: () => Promise<void>
  /** Waits between reads (tests give a fast one). */
  sleep?: (ms: number) => Promise<void>
}

/** The folder `h7 plugin dev` loads, resolved against `cwd`, or why the words are wrong. */
export function parseDev(argv: string[], cwd: string): { dir: string } | { error: string } {
  const words = argv.filter((w) => w !== "")
  const flag = words.find((w) => w.startsWith("-"))
  if (flag !== undefined) return { error: `h7 plugin dev has no ${flag}\n${DEV_USAGE}` }
  if (words.length > 1) return { error: `h7 plugin dev takes one folder\n${DEV_USAGE}` }
  return { dir: resolve(cwd, words[0] ?? ".") }
}

/** The line for a state the plugin moved to. */
export function stateLine(name: string, p: DevPlugin | undefined): string {
  if (p === undefined) return `${name}: not listed`
  if (p.status === "running") return `${name}: running`
  if (p.status === "waiting") return `${name}: waiting for what loads it`
  const code = p.code ? ` [${p.code}]` : ""
  const said = p.message ? `: ${p.message}` : ""
  const next = p.next ? `\n  next: ${p.next}` : ""
  return `${name}: ${p.status}${said}${code}${next}`
}

/** Whether `plugins.log` may be read: it revives a stopped or parked plugin. */
function readsLog(p: DevPlugin | undefined): boolean {
  return p !== undefined && ["running", "waiting", "broken"].includes(p.status)
}

/** Settles on the first Ctrl+C (or a stop request), and stops catching it. */
function untilInterrupted(): Promise<void> {
  return new Promise((done) => {
    const stop = () => {
      process.off("SIGINT", stop)
      process.off("SIGTERM", stop)
      done()
    }
    process.on("SIGINT", stop)
    process.on("SIGTERM", stop)
  })
}

/** The real link: the SDK's, paired with CLI_TOOLS. */
async function openDev(home: string, env: NodeJS.ProcessEnv): Promise<DevLink> {
  const sdk = await import("./connection/sdk/identity")
  const server = await sdk.openSdk(home, { env: sdk.cliEnv(env), log: join(home, "server.log"), maxRedials: 0, tools: sdk.CLI_TOOLS })
  const plugins = server.plugins()
  return {
    add: async (dir) => (await plugins.devAdd({ dir })).name,
    remove: async (dir) => {
      await plugins.devRemove({ dir })
    },
    info: async (name) => (await plugins.list({})).plugins.find((p) => p.name === name),
    log: async (name) => (await plugins.log({ name })).lines.map((l) => ({ at: String(l.at), level: l.level, text: l.text })),
    close: () => server.close(),
  }
}

function said(error: unknown): string {
  const code = h7Code(error)
  return `${(error as Error).message}${code === undefined ? "" : ` [${code}]`}`
}

/** Runs `h7 plugin dev [dir]` until Ctrl+C; returns the exit code. */
export async function runDev(argv: string[], deps: DevDeps = {}): Promise<number> {
  const env = deps.env ?? process.env
  const out = deps.out ?? ((text: string) => void process.stdout.write(`${text}\n`))
  const err = deps.err ?? ((text: string) => void process.stderr.write(`${text}\n`))
  const sleep = deps.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)))
  const parsed = parseDev(argv, deps.cwd ?? process.cwd())
  if ("error" in parsed) {
    err(parsed.error)
    return 2
  }
  const { dir } = parsed
  // Caught from the start, so a Ctrl+C while the link opens still takes the folder out.
  let stop = false
  const stopped = (deps.stopped ?? untilInterrupted)().then(() => {
    stop = true
  })
  let link: DevLink
  try {
    link = await (deps.open ?? openDev)(h7Home(env), env)
  } catch (error) {
    err(`h7: cannot reach h7-server: ${(error as Error).message}`)
    return failedStatus(error)
  }
  let name: string
  try {
    name = await link.add(dir)
  } catch (error) {
    err(`h7: cannot load ${dir}: ${said(error)}`)
    link.close()
    return failedStatus(error)
  }
  out(`h7: ${name} runs from ${dir}; each save reloads it. Ctrl+C stops it and takes the folder out.`)
  const seen = new Set<string>()
  let last: string | undefined
  let failed: unknown
  while (!stop) {
    try {
      const p = await link.info(name)
      const line = stateLine(name, p)
      if (line !== last) {
        last = line
        out(line)
      }
      if (readsLog(p)) {
        for (const l of await link.log(name)) {
          const key = `${l.at} ${l.level} ${l.text}`
          if (seen.has(key)) continue
          seen.add(key)
          out(`${name} ${l.level} ${l.text}`)
        }
      }
    } catch (error) {
      failed = error
      break
    }
    await Promise.race([sleep(POLL_MS), stopped])
  }
  if (failed !== undefined) {
    err(linkClosed(failed) ? "h7: the link to h7-server closed (did the server stop?): see server.log" : `h7: ${said(failed)}`)
    link.close()
    return failedStatus(failed)
  }
  try {
    await link.remove(dir)
    out(`h7: took ${dir} out; ${name} no longer runs from it.`)
    return 0
  } catch (error) {
    err(`h7: cannot take ${dir} out: ${said(error)} (it stays loaded until the server stops)`)
    return failedStatus(error)
  } finally {
    link.close()
  }
}
