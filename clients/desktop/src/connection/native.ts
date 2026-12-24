// What the page asks of the system, through the Rust core's own commands.
// The tests give a stand-in.

import { invoke } from "@tauri-apps/api/core"

export interface Native {
  /** Opens a link of an answer in the user's browser or mail app; the core refuses all but http, https and mailto. */
  openLink: (url: string) => Promise<void>
  /** Shows the page at `percent` of its size. None in a plain browser, which has keys of its own for that. */
  zoom?: (percent: number) => Promise<void>
}

export const tauriNative: Native = {
  openLink: (url) => invoke("open_link", { url }),
  zoom: (percent) => invoke("zoom", { percent }),
}
