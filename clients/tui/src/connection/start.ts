// Connecting at startup: start h7-server if nothing listens yet. The
// starting and waiting are shared with `h7 web` (protocol/ts/start.ts);
// this connects with the TUI's client.

import { reachOrStart, type StartOptions as Shared } from "../../../../protocol/ts/start"
import { Client } from "./client"

export {
  connectError,
  nothingListens,
  serverPath,
  START_TIMEOUT_MS,
  type Started,
  startDetached,
} from "../../../../protocol/ts/start"

export interface StartOptions extends Shared {
  /** The home's server key: only a server that proves it knows it is used. */
  key?: string
}

/** Connects, starting the server first when nothing listens. */
export function connectOrStart(options: StartOptions): Promise<Client> {
  return reachOrStart(options, () => Client.connect(options.address, undefined, options.key))
}
