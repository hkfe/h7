// What the page asks of its link for the plugins' UI (spec 9.6);
// ./sdk/plugin_ui.ts answers it.

import type { AccentView, Action, DecodedOption, MountView, UiEvent } from "@h7/client"

export interface PluginUiLink {
  /** Every plugin's mounts, by order, plugin and id. One that did not change is the same object. */
  mounts(): readonly MountView[]
  /** Every plugin's palettes and words. */
  accents(): readonly AccentView[]
  /** The settings the catalog lists. */
  settings(): readonly DecodedOption[]
  /** The plugins' actions that keys run, in the server's order. The same list until it changes. */
  actions(): readonly Action[]
  /** Has its plugin run `action`, about the thread shown. It fails with the server's reason. */
  press(action: Action): Promise<void>
  /** Gives `mount`'s own plugin what the user did there; true once it took it. It fails with the server's reason. */
  send(mount: MountView, event: UiEvent): Promise<boolean>
  /** Any of these changed. */
  onChange(handler: () => void): void
}
