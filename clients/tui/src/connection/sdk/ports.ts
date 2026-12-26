// The service ports (Plan 12 Task 12 binds them to the thread, commands,
// node and plugin services once their schemas are merged). Until then
// every call says it is not bound, so nothing pretends to work.

import type { H7Client } from "@h7/client"

import { ServerError } from "../port"
import type { Ports } from "./types"

/** The ServerError details code of a port that is not bound yet. */
export const UNBOUND = "h7/tui_unbound"

export function servicePorts(_client: H7Client): Ports {
  const no = async (): Promise<never> => {
    throw new ServerError("unavailable", "this build of the TUI has no H7 0.6 service bindings yet", false, undefined, { code: UNBOUND })
  }
  // A typed literal: a key added to or dropped from Ports fails typecheck here.
  const ports: Ports = {
    listChats: no,
    open: no,
    detach: no,
    close: no,
    send: no,
    chipRemove: no,
    approve: no,
    seen: no,
    answer: no,
    interrupt: no,
    queue: no,
    setModel: no,
    setMode: no,
    commands: no,
    runCommand: no,
    backends: no,
    stop: no,
    viewEvent: no,
    onDelta: () => () => {},
  }
  return ports
}
