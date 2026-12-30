// The settings of H7 0.6: the catalog's list, in the server's order and
// words, each changed with catalog.set, and a plugin's secret stored with
// secrets.set_plugin. The Rust core asks the user before most of them
// (src-tauri/src/wire/settings.rs). A secret passes through `store` and is
// kept nowhere here.

import { type DecodedOption, knownOptionKind, OptionKind } from "@h7/client"

import type { App } from "./app"
import { refusal } from "./asks"
import { Watch } from "./watch"

/** The one value no window sets: without approvals. The core refuses it too. */
const UNGUARDED = "bypasspermissions"

export const unguarded = (value: string | undefined) => value?.toLowerCase().includes(UNGUARDED) ?? false

/** Settings of one source. */
export interface SettingGroup {
  source: string
  title: string
  ids: readonly string[]
}

export interface SettingSaid {
  bad: boolean
  text: string
}

/** H7's own first, then each plugin's, as the server lists them. */
export function groupsOf(settings: readonly DecodedOption[]): SettingGroup[] {
  const groups = new Map<string, string[]>()
  for (const { source, id } of settings) groups.set(source, [...(groups.get(source) ?? []), id])
  return [...groups].map(([source, ids]) => ({ source, title: source === "builtin" ? "H7" : source.replace(/^plugin:/, ""), ids }))
}

export class Settings {
  readonly watch = new Watch()
  /** What was typed and not saved, by setting: it outlives the page of settings. Never a secret. */
  private readonly drafts = new Map<string, string>()
  /** What was sent, until the server's list has it. */
  private readonly sent = new Map<string, string>()
  private readonly saids = new Map<string, SettingSaid>()
  private readonly busy = new Set<string>()
  /** Goes up with each list of the server's. */
  private lists = 0

  constructor(private readonly app: App) {
    app.link.onCatalog?.(() => {
      this.lists++
      for (const id of this.sent.keys()) if (!this.busy.has(id)) this.sent.delete(id)
      this.watch.changed()
    })
  }

  get list(): readonly DecodedOption[] {
    return this.app.link.catalog?.settings() ?? []
  }

  /** Whether this server's settings are changed here. */
  get can(): boolean {
    return this.app.link.set !== undefined
  }

  get(id: string): DecodedOption | undefined {
    return this.list.find((one) => one.id === id)
  }

  /** What the server has, or was just sent; the default without one. */
  value(one: DecodedOption): string {
    return this.sent.get(one.id) || (this.sent.has(one.id) ? "" : one.value) || (one.default ?? "")
  }

  /** What its text box shows. */
  typed(one: DecodedOption): string {
    return this.drafts.get(one.id) ?? this.value(one)
  }

  said(id: string): SettingSaid | undefined {
    return this.saids.get(id)
  }

  saving(id: string): boolean {
    return this.busy.has(id)
  }

  /** Whether it can be changed here: not one the server turned off, nor of a kind this app does not know. */
  editable(one: DecodedOption): boolean {
    return this.can && one.enabled && knownOptionKind(one)
  }

  /** Whether "Use the default" does something here: the core never lets it turn approvals off. */
  resets(one: DecodedOption): boolean {
    return !one.secret && !!one.value && !unguarded(one.default)
  }

  type(one: DecodedOption, text: string) {
    if (one.secret) return
    if (text === this.value(one)) this.drafts.delete(one.id)
    else this.drafts.set(one.id, text)
    this.saids.delete(one.id)
    this.watch.changed()
  }

  unsaved(id: string): boolean {
    return this.drafts.has(id)
  }

  /** Drops what was typed. */
  drop(id: string) {
    this.drafts.delete(id)
    this.saids.delete(id)
    this.watch.changed()
  }

  /** Saves what was typed; an emptied box gives the default back. */
  async save(one: DecodedOption): Promise<void> {
    const text = this.drafts.get(one.id)
    if (text === undefined) return
    // A list is an item a line: empty ones say nothing.
    const lines = text.split("\n").map((line) => line.trim())
    await this.set(one, one.list ? lines.filter((line) => line !== "").join("\n") : text)
  }

  async set(one: DecodedOption, value: string): Promise<void> {
    const { link } = this.app
    if (one.secret || !link.set) return
    await this.send(one.id, value, () => link.set!(one.id, value))
  }

  /** Stores a plugin's secret, or with "" removes it. Whoever calls forgets it at once. */
  async store(one: DecodedOption, value: string): Promise<void> {
    const { link } = this.app
    const plugin = /^plugin:(.+)$/.exec(one.source)?.[1]
    if (!one.secret || !plugin || !link.setSecret) return
    await this.send(one.id, undefined, () => link.setSecret!(plugin, one.id, value), value === "" ? "Removed" : "Stored")
  }

  private async send(id: string, value: string | undefined, ask: () => Promise<void>, done?: string): Promise<void> {
    if (this.busy.has(id)) return
    this.busy.add(id)
    this.saids.delete(id)
    if (value !== undefined) this.sent.set(id, value)
    this.watch.changed()
    const { lists } = this
    const draft = this.drafts.get(id)
    try {
      await ask()
      if (this.drafts.get(id) === draft) this.drafts.delete(id)
      // The list with it may have come before the answer.
      if (this.lists !== lists) this.sent.delete(id)
      if (done) this.saids.set(id, { bad: false, text: done })
    } catch (error) {
      this.sent.delete(id)
      const { kind, text } = refusal(error as Error)
      if (kind === "link") this.saids.set(id, { bad: true, text: "The connection dropped: see whether it was changed, then try again." })
      else if (kind === "refused" && text.startsWith("It changed")) this.saids.set(id, { bad: true, text: "It changed while the system's dialog was open: try again." })
      else this.saids.set(id, { bad: kind !== "declined", text: kind === "declined" ? "Not changed: you said no in the system's dialog." : text })
    } finally {
      this.busy.delete(id)
      this.watch.changed()
    }
  }
}

/** What a list's box asks for, after the server's own help. */
export function listHelp(one: DecodedOption): string | undefined {
  if (!one.list) return undefined
  return one.kind === OptionKind.CHOICE ? `One a line: ${one.choices.map((choice) => choice.value).join(", ")}.` : "One a line."
}
