// What the page asks of the system, through the Rust core's own commands.
// The tests give a stand-in.

import { invoke } from "@tauri-apps/api/core"

export interface Native {
  /** Opens a link of an answer in the user's browser or mail app; the core refuses all but http, https and mailto. */
  openLink: (url: string) => Promise<void>
  /** Asks for a folder in the system's dialog; null when the user cancels. A new thread may then start in it. */
  pickFolder: () => Promise<string | null>
  /**
   * The names of the files in `folder` and below it, for `@`: with `/`,
   * from `folder` on, sorted. Only a folder a new thread may start in;
   * `more`: there are more, or time ran out, maybe before the first.
   */
  listFiles: (folder: string) => Promise<{ files: string[]; more: boolean }>
  /** The drafts earlier windows left on disk, now this one's. */
  loadDrafts: () => Promise<{ name: string; text: string }[]>
  /** Keeps a draft on disk in place of what it was; null: it goes. */
  keepDraft: (name: string, text: string | null) => Promise<void>
  /** Shows the page at `percent` of its size. None in a plain browser, which has keys of its own for that. */
  zoom?: (percent: number) => Promise<void>
  /** Closes the window, as its own button does. None in a plain browser. */
  closeWindow?: () => Promise<void>
  /** The first name of the account on this computer, "" when it is not known. For the sidebar only: it goes to no server and no log. */
  accountName?: () => Promise<string>
  /** Says in the system's dialog how a login goes, then opens a terminal window where the user adds an account of `provider`: its own program does the login. False when the user said no. None in a plain browser. */
  addAccount?: (provider: string) => Promise<boolean>
}

export const tauriNative: Native = {
  openLink: (url) => invoke("open_link", { url }),
  pickFolder: () => invoke("pick_folder"),
  listFiles: (folder) => invoke("list_files", { folder }),
  loadDrafts: () => invoke("drafts_load"),
  keepDraft: (name, text) => invoke("drafts_keep", { name, text }),
  zoom: (percent) => invoke("zoom", { percent }),
  closeWindow: () => invoke("close_window"),
  accountName: () => invoke("account_name"),
  addAccount: (provider) => invoke("add_account", { provider }),
}
