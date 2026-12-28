// What the parts of the 0.6 link (prompts, sends, and one file for each
// feature) need of it: the client, the service ports, the tree's nodes, and
// the way to the page.

import type { H7Client, Replica, ReplicaNode } from "@h7/client"

import type { Event } from "../../protocol"
import type { UiMessage } from "../client"
import type { Ports } from "./types"

export interface Host {
  readonly client: H7Client
  readonly ports: Ports
  /** A node, from whichever subscription holds it. */
  node(address: string): ReplicaNode | undefined
  /** The replica that holds the node. */
  replicaOf(address: string): Replica | undefined
  ofType(type: string): ReplicaNode[]
  /** Gives the page an event of a thread, after the last entry of its log. */
  event(thread: string, event: Event): void
  /** Puts a piece on the window. */
  ui(message: UiMessage): void
}
