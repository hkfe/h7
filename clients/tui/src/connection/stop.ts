// `h7 stop`: asks the home's H7 0.6 server to stop, over the SDK.

import { ServerError } from "./port"
import type { Identity } from "./sdk/identity"
import { nothingListens, serverPath06 } from "./start"

/** What `h7 stop` says when no server runs on the home. */
export const NOT_RUNNING = "h7-server is not running"

/** The SDK codes a stop request fails with when the link closes as the server stops. */
const STOPPED: ReadonlySet<string> = new Set(["h7/sdk_closed", "h7/sdk_reconnected"])

/** The H7 code of a failed request: a ServerError keeps it in `details`, an H7Error has it as `code`. */
export function h7Code(error: unknown): string | undefined {
  if (error instanceof ServerError) return (error.details as { code?: unknown } | undefined)?.code as string | undefined
  const code = (error as { code?: unknown } | null)?.code
  return typeof code === "string" && code.startsWith("h7/") ? code : undefined
}

/** What stopServer needs; tests inject fakes. */
export interface StopDeps {
  env?: NodeJS.ProcessEnv
  /** Links to the 0.6 server as this identity. */
  connect?: (id: Identity) => Promise<StopLink>
  /** Whether a 0.6 server listens at the endpoint. */
  listens?: (endpoint: string) => Promise<boolean>
  /** Pairs the command line's client (`h7-server pair`, hidden). */
  pair?: (name: string, keyHex: string) => Promise<void>
}

/** The link to a 0.6 server as `h7 stop` uses it. */
export interface StopLink {
  request(r: { type: "server.stop" }): Promise<unknown>
  close(): void
}

/** How a stop request ended: only the link closing (or an answer) is a stop. */
export function stopOutcome(error: unknown): { code: number; text: string } {
  const code = h7Code(error)
  if (code !== undefined && STOPPED.has(code)) return { code: 0, text: "" }
  return { code: 1, text: `h7: h7-server did not stop: ${(error as Error).message}` }
}

/**
 * Links to the home's 0.6 server as the command line's own client
 * (`tui-1-cli`, paired here when it is not), so an open window keeps its
 * link; or says why not: `link` undefined with what to print (nothing
 * runs: code 0). A server that refuses that client (one that reads
 * clients.toml only at start, from before 0.6.0) is tried as the window.
 */
export async function linkToStop<T>(
  home: string,
  connectWith: (id: Identity) => Promise<T>,
  deps: Pick<StopDeps, "env" | "listens" | "pair"> = {},
): Promise<{ link: T } | { link?: undefined; code: number; text: string }> {
  // Loaded here so `h7 stop` with no server does not load the SDK's transports.
  const sdk = await import("./sdk/identity")
  const env = deps.env ?? process.env
  try {
    await sdk.readNode(home)
  } catch (error) {
    // No node.toml: no 0.6 server ever ran on this home.
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { code: 0, text: NOT_RUNNING }
  }
  const cli = sdk.cliEnv(env)
  const ids: Identity[] = []
  let why: unknown
  try {
    const pair = deps.pair ?? ((n: string, k: string) => sdk.pairLocal(home, n, k, serverPath06(env), env))
    await sdk.prepareClient(home, sdk.clientName(cli), pair)
    ids.push(await sdk.loadIdentity(home, cli))
  } catch (error) {
    why = error
  }
  try {
    ids.push(await sdk.loadIdentity(home, env))
  } catch (error) {
    why ??= error
  }
  if (ids.length === 0) {
    // node.toml is there but no client could be made (or node.toml is bad): a 0.6 server may run that h7 cannot reach.
    const endpoint = sdk.endpointFor(home, env)
    if (await (deps.listens ?? sdk.endpointListens)(endpoint)) {
      return { code: 1, text: `h7: an H7 0.6 server runs at ${endpoint}, but h7 cannot reach it: ${(why as Error).message}` }
    }
    return { code: 0, text: NOT_RUNNING }
  }
  for (const [i, id] of ids.entries()) {
    try {
      return { link: await connectWith(id) }
    } catch (error) {
      if (sdk.refusedUnpaired(error) && i < ids.length - 1) continue
      if (nothingListens(error)) return { code: 0, text: NOT_RUNNING }
      return { code: 1, text: `h7: cannot reach h7-server: ${(error as Error).message}` }
    }
  }
  return { code: 0, text: NOT_RUNNING }
}

/**
 * `h7 stop`: asks the home's 0.6 server to stop (node stop over the SDK).
 * Only the link closing counts as a stop: a server that has no stop
 * handler, a gateway between attaches, or an unbound port is "did not
 * stop" (code 1), so h7up does not wait on a server that runs.
 */
export async function stopServer(home: string, deps: StopDeps = {}): Promise<{ code: number; text: string }> {
  const sdk = await import("./sdk/identity")
  const linked = await linkToStop(home, deps.connect ?? ((i: Identity) => sdk.connectSdk(i, { maxRedials: 0 })), deps)
  if (!linked.link) return { code: linked.code, text: linked.text }
  const server = linked.link
  try {
    await server.request({ type: "server.stop" })
  } catch (error) {
    return stopOutcome(error)
  } finally {
    server.close()
  }
  return { code: 0, text: "" }
}
