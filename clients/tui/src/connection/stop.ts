// `h7 stop`: asks the running h7-server to stop.

import { connect } from "node:net"

import { Client, ServerError } from "./client"
import type { Identity } from "./sdk/identity"
import { nothingListens } from "./start"

/**
 * Stops the server at `address`: what to print and the exit code. Only
 * nothing listening is "not running"; any other failure to reach the
 * server, or a server that refuses to stop, is an error, so a caller
 * that checks the exit code (h7up) does not wait for a server that is
 * still there.
 */
export async function stopServer(address: string): Promise<{ code: number; text: string }> {
  let client: Client
  try {
    // A server of another version is stopped too: that is what the mismatch message asks for.
    client = await Client.connectAny(address)
  } catch (error) {
    if (nothingListens(error)) return { code: 0, text: "h7-server is not running" }
    return { code: 1, text: `h7: cannot reach h7-server: ${(error as Error).message}` }
  }
  try {
    await client.request({ type: "server.stop" })
  } catch (error) {
    // A refusal means it did not stop; the connection closing as it stops is a stop.
    if (error instanceof ServerError) return { code: 1, text: `h7: h7-server did not stop: ${error.message}` }
  } finally {
    client.close()
  }
  return { code: 0, text: "" }
}

/** The SDK codes a stop request fails with when the link closes as the server stops. */
const STOPPED: ReadonlySet<string> = new Set(["h7/sdk_closed", "h7/sdk_reconnected"])

/** The H7 code of a failed request: a ServerError keeps it in `details`, an H7Error has it as `code`. */
function h7Code(error: unknown): string | undefined {
  if (error instanceof ServerError) return (error.details as { code?: unknown } | undefined)?.code as string | undefined
  const code = (error as { code?: unknown } | null)?.code
  return typeof code === "string" && code.startsWith("h7/") ? code : undefined
}

/** What stopAny needs; tests inject fakes. */
export interface StopDeps {
  env?: NodeJS.ProcessEnv
  /** Links to the 0.6 server as this window. */
  connect?: (id: Identity) => Promise<{ request(r: { type: "server.stop" }): Promise<unknown>; close(): void }>
  /** Whether a 0.6 server listens at the endpoint. */
  listens?: (endpoint: string) => Promise<boolean>
}

/**
 * `h7 stop` in 0.6.0: asks a 0.6 server on `home` first (node stop over
 * the SDK), then a 0.5 server at `address`, so an upgrade can stop either.
 * The 0.5 fallback is why the shipping binary still carries the v8 client
 * (owner question 7). Only the link closing counts as a stop: a server
 * that has no stop handler, a gateway between attaches, or an unbound port
 * is "did not stop" (code 1), so h7up does not wait on a server that runs.
 */
export async function stopAny(home: string, address: string, deps: StopDeps = {}): Promise<{ code: number; text: string }> {
  // Loaded here so the 0.5 path does not load the SDK (and start.ts stays free of a cycle).
  const sdk = await import("./sdk/identity")
  const env = deps.env ?? process.env
  let id: Identity
  try {
    id = await sdk.loadIdentity(home, env)
  } catch (error) {
    // No node.toml: no 0.6 server ever ran on this home.
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return stopServer(address)
    // node.toml is there but this window has no key (or a bad name): a 0.6 server may run that it cannot reach.
    const endpoint = sdk.endpointFor(home, env)
    if (await (deps.listens ?? sdk.endpointListens)(endpoint)) {
      return { code: 1, text: `h7: an H7 0.6 server runs at ${endpoint}, but this window cannot reach it: ${(error as Error).message}` }
    }
    return stopServer(address)
  }
  let server: Awaited<ReturnType<NonNullable<StopDeps["connect"]>>>
  try {
    server = await (deps.connect ?? ((i: Identity) => sdk.connectSdk(i, { maxRedials: 0 })))(id)
  } catch (error) {
    if (!nothingListens(error)) return { code: 1, text: `h7: cannot reach h7-server: ${(error as Error).message}` }
    return stopServer(address)
  }
  try {
    await server.request({ type: "server.stop" })
  } catch (error) {
    const code = h7Code(error)
    if (code === undefined || !STOPPED.has(code)) return { code: 1, text: `h7: h7-server did not stop: ${(error as Error).message}` }
  } finally {
    server.close()
  }
  return { code: 0, text: "" }
}

/** Whether anything still listens at `address` (a server that is stopping has not let go yet). */
export function listening(address: string): Promise<boolean> {
  return new Promise((resolve) => {
    const socket = connect(address)
    socket.once("connect", () => {
      socket.destroy()
      resolve(true)
    })
    socket.once("error", (error) => resolve(!nothingListens(error)))
  })
}
