// The seam for the 0.5.0 view renderer. Protocol 8 adds `view` messages
// (a plugin describes a view as data; the client draws it). This build
// speaks protocol 7 and draws none: `renderView` answers undefined, and
// whoever calls it draws its own fallback. The renderer that comes with
// protocol 8 goes in this folder and is reached only through here; the
// approval cards never go through it (they are drawn by controls/, from
// the real tool input, whatever a view says).

import type { JSX } from "solid-js"

/** A view as protocol 8 will carry it; opaque until then. */
export type View = { readonly kind: string } & Record<string, unknown>

/** Draws `view`, or undefined when this build cannot (all of them, for now). */
export function renderView(_view: View): JSX.Element | undefined {
  return undefined
}
