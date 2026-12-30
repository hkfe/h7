// The plugins' UI as the server's tree has it: the Mount and Accent nodes
// under `plugin/**`, read by the SDK (sdk/ts/src/client/ui.ts). A plugin may
// draw ten times a second, so only the mounts that changed are read again.

import { type AccentView, accents, type Action, type Changes, type DecodedOption, mountOf, mounts, type MountView, type Replica, type TreeSub, type UiEvent } from "@h7/client"

import type { PluginUiLink } from "../plugin_ui"

const OURS = /\/plugin\/[^/]+\/(ui|accent)\//
const SETTING = /\/catalog\//

export class PluginNodes implements PluginUiLink {
  private mounted: readonly MountView[]
  private offered: readonly AccentView[]
  private listed: readonly DecodedOption[] | undefined
  private acts: readonly Action[] | undefined
  private readonly handlers = new Set<() => void>()
  private readonly stops: (() => void)[]

  constructor(
    private readonly tree: Pick<TreeSub, "replica" | "warnings">,
    catalog: Replica,
    private readonly read: { settings(): readonly DecodedOption[]; actions(): readonly Action[] },
    readonly send: (mount: MountView, event: UiEvent) => Promise<boolean>,
    readonly press: (action: Action) => Promise<void>,
  ) {
    this.mounted = mounts(tree.replica, tree.warnings)
    this.offered = accents(tree.replica)
    this.stops = [
      tree.replica.changed.connect((c) => this.changed(c)),
      catalog.changed.connect((c) => {
        if (!c.full && ![...c.changed, ...c.removed].some((address) => SETTING.test(address))) return
        this.listed = this.acts = undefined
        this.tell()
      }),
    ]
  }

  mounts(): readonly MountView[] {
    return this.mounted
  }

  accents(): readonly AccentView[] {
    return this.offered
  }

  settings(): readonly DecodedOption[] {
    return (this.listed ??= this.read.settings())
  }

  actions(): readonly Action[] {
    return (this.acts ??= this.read.actions().filter((action) => action.source.startsWith("plugin:")))
  }

  onChange(handler: () => void): void {
    this.handlers.add(handler)
  }

  close(): void {
    for (const stop of this.stops) stop()
    this.handlers.clear()
  }

  private changed(c: Changes): void {
    const { replica, warnings } = this.tree
    const others = new Set([...c.changed, ...c.removed].filter((address) => OURS.test(address)))
    if (!c.full && others.size === 0) return
    const kept = new Map(c.full ? [] : this.mounted.map((mount) => [mount.address, mount]))
    this.mounted = replica
      .ofType("Mount")
      .flatMap((node) => (others.has(node.address) ? undefined : kept.get(node.address)) ?? mountOf(node, warnings) ?? [])
      .sort(byOrder)
    this.offered = accents(replica)
    this.tell()
  }

  private tell(): void {
    for (const handler of this.handlers) handler()
  }
}

const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)
/** As the SDK's `mounts`. */
const byOrder = (a: MountView, b: MountView) => a.order - b.order || cmp(a.pluginName, b.pluginName) || cmp(a.id, b.id)
