// The 0.5 wire's own parts, which the TUI's model (src/model.ts) no longer
// has: the hello, the declaration and the debug tap. For the v8 client of
// the snap harness only; delete with snap/v05.

import type { ClientMessage, ServerMessage, ViewColor } from "../../src/model"

export const PROTOCOL = 8
export const MIN_PROTOCOL = 6

export type WireClientMessage =
  | ClientMessage
  | { "type": "hello", id: number, protocol: number, client: string, version: string, nonce?: string, min_protocol?: number, declaration?: ClientDeclaration }

export type WireServerMessage =
  | ServerMessage
  | { "type": "hello_ok", id: number, protocol: number, server_version: string, epoch: number, proof?: string, conn?: number, caps?: Array<string>, limits?: Limits }

export type ClientDeclaration = {
  kind: ClientKind,
  name: string,
  version: string,
  platform: Platform,
  caps: Array<string>,
  instance: string,
  pid?: number,
  label?: string,
  view?: ViewCaps,
};

export type ClientKind = "tui" | "web" | "desktop" | "mobile" | "qa" | "debug" | "cli" | "other";

export type Platform = {
  os: string,
  arch: string,
  runtime?: string,
  terminal?: string,
};

export type Limits = {
  max_line: number,
  backlog: number,
  max_backlog: number,
  in_flight?: number,
  in_flight_bytes?: number,
};

export type ViewCaps = {
  components: Array<string>,
  surfaces: Array<string>,
  anim: boolean,
  color: ViewColor,
  min_columns?: number,
};

