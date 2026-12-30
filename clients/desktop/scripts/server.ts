// A real h7-server from a script or a test: what the Rust core does for the
// page (src-tauri/src/wire/), without its gate and its dialogs, for the
// server of a home made for the occasion.

import { spawnSync } from "node:child_process"
import { existsSync, readFileSync } from "node:fs"
import { join, resolve } from "node:path"

import { type Conn, decodeEnvelope, DEFAULT_WIRE, encodeEnvelope, H7Error } from "@h7/client"
import { clientKeyPath, defaultEndpoint, dialPipe, ensureClientKey, loadClientSigner } from "@h7/client/node"

import { OpenError } from "../src/connection/errors"
import type { ServerLink } from "../src/connection/link"
import { connectWire, type Core, fromBase64, toBase64 } from "../src/connection/wire"

/** The name the app itself links as (src-tauri/src/wire/identity.rs). */
export const APP = "desktop"

/** What the app may do on its server, as it pairs itself there. */
const TOOLS = "*,logs:read,server:stop,accounts:use"

const hex = (bytes: Uint8Array) => Buffer.from(bytes).toString("hex")

/** The arguments of a server for `home` alone: on its pipe and not on the one port that servers share. */
export const serve = (home: string): string[] => ["serve", "--home", home, "--listen", defaultEndpoint(home)]

/** Pairs client `name` with the home's node, as the app pairs itself; `server` is the h7-server program. */
export async function pair(server: string, home: string, name = APP): Promise<void> {
  const { signer } = await ensureClientKey(home, name)
  const done = spawnSync(server, ["pair", name, hex(signer.publicKey), "--tools", TOOLS, "--isolation", "I0", "--home", home], { encoding: "utf8" })
  if (done.status !== 0) throw new Error(`h7-server pair failed: ${done.error?.message ?? done.stderr}`)
}

/** The connection to the server of `home`; an OpenError when nothing listens there. */
async function dial(home: string): Promise<Conn> {
  try {
    return await dialPipe(defaultEndpoint(home), DEFAULT_WIRE)
  } catch (error) {
    throw new OpenError("nothing_listens", (error as Error).message)
  }
}

/** The core's commands for client `name` of `home`, on a server that runs: none is started. `opened` hears of each connection. */
export function coreOf(home: string, name = APP, opened: (conn: Conn) => void = () => {}): Core {
  const conns = new Map<number, Conn>()
  let last = 0
  return {
    async open(_start, on) {
      const conn = await dial(home)
      const link = ++last
      conns.set(link, conn)
      opened(conn)
      void (async () => {
        for (let env = await conn.recv(); env; env = await conn.recv()) on({ type: "frame", data: toBase64(encodeEnvelope(env)) })
      })().catch(() => {}).finally(() => on({ type: "closed" }))
      const node = Bun.TOML.parse(readFileSync(join(home, "node.toml"), "utf8")) as { owner: string; node: string }
      const at = `h7://${node.owner}/${node.node}`
      return { link, node: at, client: `${at}/client/${name}`, key: hex((await loadClientSigner(home, name)).publicKey), paired: false }
    },
    async send(link, data) {
      const conn = conns.get(link)
      if (!conn) throw H7Error.sdk("h7/sdk_closed")
      await conn.send(decodeEnvelope(fromBase64(data)))
    },
    sign: async (_link, msg) => toBase64(await (await loadClientSigner(home, name)).sign(fromBase64(msg))),
    close: async (link) => void (await conns.get(link)?.close()),
  }
}

/** The page's link to the server of `home`, as client `name`. */
export const linkTo = (home: string, name = APP): Promise<ServerLink> => connectWire(coreOf(home, name))

/** True when a server listens for `home`. */
export async function listens(home: string): Promise<boolean> {
  try {
    await (await dial(home)).close()
    return true
  } catch {
    return false
  }
}

/** True when the server of `home` knows the app and answers it. */
export async function answers(home: string): Promise<boolean> {
  if (!(await listens(home))) return false
  const link = await linkTo(home)
  try {
    await link.request({ type: "sessions.list" })
    return true
  } finally {
    link.close()
  }
}

/** The processes that serve `home`: it is in their command line, and a trial's home is no one else's. */
export function serversOf(home: string): number[] {
  const windows = process.platform === "win32"
  const [command, args] = windows
    ? ["powershell", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.CommandLine)\" }"]] as const
    : ["ps", ["-axww", "-o", "pid=,args="]] as const
  const { stdout } = spawnSync(command, args, { encoding: "utf8", maxBuffer: 1 << 28 })
  return (stdout ?? "").split("\n").flatMap((line) => {
    const [, pid, said] = /^\s*(\d+) (.*)$/.exec(line.trimEnd()) ?? []
    const at = said?.indexOf(" serve ") ?? -1
    const its = at >= 0 && `${said!.slice(at).replaceAll('"', "")} `.includes(` --home ${home} `)
    return its ? [Number(pid)] : []
  })
}

/** Asks the server of `home` to stop, and waits until its process has ended:
 * it stops listening first, and still writes to its home after that. One that
 * does not stop within `patience` ms is ended, and that is an error. */
export async function stopServer(home: string, patience = 20_000): Promise<void> {
  const deadline = Date.now() + patience
  const left = <T>(work: Promise<T>) => Promise.race([work, Bun.sleep(Math.max(0, deadline - Date.now())).then(() => Promise.reject(new Error("no answer")))])
  let why = ""
  let asked = false
  for (;;) {
    const listening = await listens(home)
    if (!listening && serversOf(home).length === 0) return
    // An app that never got that far has no key the server knows.
    if (listening && !asked && existsSync(clientKeyPath(home, APP))) {
      const linked = linkTo(home)
      try {
        await left((async () => (await linked).stopServer(false))())
        asked = true
      } catch (error) {
        why = `: ${(error as Error).message}`
      } finally {
        void linked.then((link) => link.close(), () => {})
      }
    }
    if (Date.now() > deadline || (listening && !asked && why === "")) break
    await Bun.sleep(100)
  }
  // Not left behind: it is the trial's own.
  for (const pid of serversOf(home)) process.kill(pid, "SIGKILL")
  throw new Error(`h7-server of ${home} did not stop${why}`)
}

// `bun scripts/server.ts`: stops the server of the temporary `H7_HOME`, which must run.
if (import.meta.main) {
  // Never the user's own server.
  if (!process.env.H7_HOME) throw new Error("set H7_HOME to the temporary home of the server to stop")
  // As the app gives it to the server (src-tauri/src/wire/home.rs): the pipe
  // on Windows is named after the path as written, `/` or `\`.
  const home = resolve(process.env.H7_HOME)
  if (!(await listens(home))) throw new Error(`no h7-server listens for ${home}`)
  await stopServer(home)
}
