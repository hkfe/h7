// What this client understands: its part of the declaration a protocol-7
// hello carries (see protocol/CHANGES.md). The transport adds who it is.

import type { ViewCaps } from "../protocol"
import { DRAWN } from "../view/node"
import type { Declared } from "./transport"

/**
 * What this client understands. Not lanes: the app relies on its requests
 * running in the order it sent them. Nor what the page does not show or
 * send yet (images, chips, `commands.claude`): each comes with its code.
 */
export const CAPS = ["errors.v2", "output.delta", "view"]

/**
 * What plugin views the page draws (with the `view` capability): the bars'
 * segments, standing still, and one float, the models plugin's list. Floats
 * cannot be named one by one: any other that comes is closed (state/models.ts).
 */
export const VIEW: ViewCaps = { components: [...DRAWN], surfaces: ["segment", "float"], anim: false, color: "truecolor" }

/** What the page declares on every connection. */
export function declared(): Declared {
  return { caps: [...CAPS], view: VIEW }
}
