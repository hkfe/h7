// What the page asks of its link for the plugins' UI (H7 0.6, spec 9.6);
// ./sdk/plugin_ui.ts answers it.

import type { AccentView, DecodedOption, MountView, UiEvent } from "@h7/client"

export interface PluginUiLink {
  /** Every plugin's mounts, by order, plugin and id. One that did not change is the same object. */
  mounts(): readonly MountView[]
  /** Every plugin's palettes and words. */
  accents(): readonly AccentView[]
  /** The settings the catalog lists. */
  settings(): readonly DecodedOption[]
  /** Gives `mount`'s own plugin what the user did there; true once it took it. It fails with the server's reason. */
  send(mount: MountView, event: UiEvent): Promise<boolean>
  /** Any of these changed. */
  onChange(handler: () => void): void
}
