// The client requests the gateway forwards from a browser: exactly the
// requests in the v1 table of docs/design/web-client.md. Every other
// request type, known to the protocol or not, is answered `forbidden` by
// the gateway and never reaches h7-server. An allowlist, not a denylist:
// a request added to the protocol later stays refused until it is added
// here on purpose.
//
// This is the seam for protocol 8: its view messages are added to this
// list (and to the v1 table) when the view renderer lands, not before.
//
// No runtime imports: the gateway and the mock (Node type stripping) load
// this file as it is.

import type { ClientMessage } from "../protocol.ts"

export const V1_REQUESTS: ReadonlySet<ClientMessage["type"]> = new Set<ClientMessage["type"]>([
  // core
  "hello",
  "ui.load",
  "session.open",
  "session.detach",
  // W2: the thread list and the conversation
  "chats.list",
  "sessions.list",
  "session.send",
  "session.interrupt",
  "commands.list",
  "command.run",
  // W3: approvals, questions, UI pieces, settings
  "session.approve",
  "session.answer",
  "ui.reply",
  "ui.form.reply",
  "session.set_model",
  "session.set_mode",
  "backends.list",
])

/** Whether the gateway forwards a request of this type. */
export function forwarded(type: string): boolean {
  return (V1_REQUESTS as ReadonlySet<string>).has(type)
}
