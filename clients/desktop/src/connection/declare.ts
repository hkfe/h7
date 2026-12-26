// What this client understands: its part of the declaration a protocol-7
// hello carries (see protocol/CHANGES.md). The transport adds who it is.

import type { ViewCaps } from "../protocol"
import { DRAWN } from "../view/node"
import type { Declared } from "./transport"

/**
 * What this client understands. Not lanes: the app relies on its requests
 * running in the order it sent them. Nor the plugins' context chips, which
 * the page does not show yet.
 */
export const CAPS = ["images", "errors.v2", "output.delta", "commands.claude", "view", "approvals.seen", "window.state"]

/**
 * What plugin views the page draws (with the `view` capability): the bars'
 * segments, and the bundled plugins' floats, screens and decorations of rows.
 * They cannot be named one by one: another float or screen that comes is
 * closed, and another decoration is not drawn (state/surfaces.ts). Not
 * splits: no bundled plugin has one, and the window has no place for it.
 */
export const VIEW: ViewCaps = { components: [...DRAWN], surfaces: ["segment", "float", "screen", "decoration"], anim: true, color: "truecolor" }

/** What the page declares on every connection. */
export function declared(): Declared {
  return { caps: [...CAPS], view: VIEW }
}
