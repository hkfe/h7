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
