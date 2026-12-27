// Where the server listens by default (Plan 11B decision 9: owner
// question 2) and dialing any endpoint. The default depends on the home
// only, so a throwaway H7_HOME never dials the owner's server.
//
// The home string is hashed exactly as given, as the server hashes
// h7_home()'s text: no resolving, normalizing or trailing-separator trim.

import { blake3 } from "@noble/hashes/blake3.js"

import type { WireConfig } from "../wire/config.js"
import type { Conn } from "../wire/conn.js"
import { dialWs } from "../wire/ws.js"
import { dialPipe } from "./pipe.js"

export function defaultEndpoint(home: string, platform: NodeJS.Platform = process.platform): string {
  // Plain concatenation, as Rust's home.join("run").join("h7.sock"): no
  // normalizing of `.` or `..` (a symlink before `..` would make them differ),
  // and a separator added only when the home does not end in one.
  if (platform !== "win32") return `pipe:${home}${home.endsWith("/") ? "" : "/"}run/h7.sock`
  const hash = blake3(new TextEncoder().encode(home.toLowerCase()))
  return `pipe:h7-06-${Array.from(hash.subarray(0, 6), (b) => b.toString(16).padStart(2, "0")).join("")}`
}

export function dialEndpoint(endpoint: string, cfg: WireConfig): Promise<Conn> {
  return endpoint.startsWith("pipe:") ? dialPipe(endpoint, cfg) : dialWs(endpoint, cfg)
}
