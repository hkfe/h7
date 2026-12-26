// `h7 stop`: asks the running h7-server to stop.

import { connect } from "node:net"

import { Client, ServerError } from "./client"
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

/**
 * `h7 stop` in 0.6.0: asks a 0.6 server on `home` first (node stop over
 * the SDK), then a 0.5 server at `address`, so an upgrade can stop either.
 * The 0.5 fallback is why the shipping binary still carries the v8 client
 * (owner question 7).
 */
export async function stopAny(home: string, address: string): Promise<{ code: number; text: string }> {
  // Loaded here so the 0.5 path does not load the SDK (and start.ts stays free of a cycle).
  const { connectSdk, loadIdentity, UNBOUND } = await import("./sdk/identity")
  // No node.toml or no key: no 0.6 server ever ran here for this window.
  const id = await loadIdentity(home).catch(() => undefined)
  if (id) {
    let server: Awaited<ReturnType<typeof connectSdk>>
    try {
      server = await connectSdk(id, { maxRedials: 0 })
    } catch (error) {
      if (!nothingListens(error)) return { code: 1, text: `h7: cannot reach h7-server: ${(error as Error).message}` }
      return stopServer(address)
    }
    try {
      await server.request({ type: "server.stop" })
    } catch (error) {
      const unbound = error instanceof ServerError && (error.details as { code?: string } | undefined)?.code === UNBOUND
      // A plain "unavailable" is the link going down as the server stops: that is a stop.
      if (unbound || (error instanceof ServerError && error.code !== "unavailable")) {
        return { code: 1, text: `h7: h7-server did not stop: ${error.message}` }
      }
    } finally {
      server.close()
    }
    return { code: 0, text: "" }
  }
  return stopServer(address)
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
