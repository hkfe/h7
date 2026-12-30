// The plugins' UI in this window (spec 9.6): which mounts show, what
// has the thread's place, the toasts of the moment, and the palette and words
// the user picked. The rules are the TUI's (clients/tui/src/state/app.ts,
// "Plugin UI"). A plugin never takes the keys or the window by itself: what
// comes at once (`now`) or when nobody is there (`idle`) only takes the
// thread's place, and goes with Esc. Drawn by src/ui/plugin_places.tsx.

import { type AccentView, type Action, actionInfo, type DecodedOption, type MountView, type UiEvent, type UiSlot } from "@h7/client"

import type { PluginUiLink } from "../connection/plugin_ui"
import { label } from "../view/plugin_ui"
import type { Item, Transcript } from "../view/transcript"
import { Watch } from "./watch"

/** How long a toast shows. */
export const TOAST_MS = 5_000
/** How long nobody did anything before an idle screen shows. */
export const IDLE_MS = 120_000
/** The most toasts at once: the last ones. */
export const MAX_TOASTS = 4
/** The most mounts of a slot at once: each more has its place in the list. */
export const MAX_PLACED = 32
/** The most accents of a kind the list has. */
export const MAX_ENTRIES = 200

/** What the list of the plugins' UI is called. */
export const LIST = "list"
export const PANELS = actionInfo("actions.open_panels").label

/** The setting that holds everything still. */
const REDUCED = "motion.reduced"

/** Where the picks are kept. */
const PICKS = "h7.accents"
type Picks = Partial<Record<AccentView["kind"], string>>

const keyOf = (accent: AccentView) => `${accent.pluginName}/${accent.id}`

function keptPicks(): Picks {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(PICKS) ?? "{}")
    if (typeof kept !== "object" || kept === null) return {}
    return Object.fromEntries(Object.entries(kept).filter(([kind, key]) => (kind === "palette" || kind === "words") && typeof key === "string"))
  } catch {
    return {}
  }
}

/** What the state needs of the window. */
export interface PluginUiHost {
  link: PluginUiLink | undefined
  /** The thread shown. */
  thread: () => string | undefined
  /** A card waits for the user: nothing comes over the thread by itself. */
  cardWaits: () => boolean
}

interface Toast {
  /** Its time is over; kept until the plugin takes it away, so it does not come again. */
  over: boolean
  timer?: ReturnType<typeof setTimeout>
}

/** What stands in the thread: after an item, and at the end. */
export interface Placed {
  after: ReadonlyMap<Item, readonly MountView[]>
  end: readonly MountView[]
}

const NOTHING: Placed = { after: new Map(), end: [] }

export class PluginUi {
  readonly watch = new Watch()
  /** What the user opened: the list, or a mount from it. */
  private opened: string | undefined
  /** It was opened by a plugin for what the user did (an intent): closed, the thread shows, not the list; and whether it takes the keys. */
  private alone: { keys: boolean } | undefined
  /** The idle screen that shows. */
  private idle: string | undefined
  private idleTimer: ReturnType<typeof setTimeout> | undefined
  /** The screens that came by themselves and were closed. */
  private readonly dismissed = new Set<string>()
  private readonly toasts = new Map<string, Toast>()
  private readonly notes = new Map<string, string>()
  /** How often the user did something. */
  private acts = 0
  private picks = keptPicks()
  /** What `placed` gave last, and for what. */
  private last: { of: Transcript; items: number; mounts: readonly MountView[]; placed: Placed } | undefined

  constructor(
    private readonly host: PluginUiHost,
    private readonly times = { toast: TOAST_MS, idle: IDLE_MS },
  ) {
    host.link?.onChange(() => this.changed())
    this.sort()
  }

  /** The mounts, of `slot` only if given. */
  mounts(slot?: UiSlot): readonly MountView[] {
    const all = this.host.link?.mounts() ?? []
    return slot === undefined ? all : all.filter((mount) => mount.slot === slot)
  }

  mount(address: string): MountView | undefined {
    return this.mounts().find((mount) => mount.address === address)
  }

  accents(): readonly AccentView[] {
    return this.host.link?.accents() ?? []
  }

  settings(): readonly DecodedOption[] {
    return this.host.link?.settings() ?? []
  }

  /** The plugins' actions that keys run: ./plugin_keys.ts. */
  actions(): readonly Action[] {
    return this.host.link?.actions() ?? []
  }

  async press(action: Action): Promise<void> {
    await this.host.link?.press(action)
  }

  /** The user, or the setting, asks for nothing that moves. */
  get still(): boolean {
    const option = this.settings().find((one) => one.id === REDUCED)
    return (option?.value || option?.default) === "true"
  }

  /** Whether the plugins show or offer anything. */
  get any(): boolean {
    return this.mounts().length > 0 || this.accents().length > 0
  }

  // What the user does

  /** What the last thing done in mount `address` came to, when its plugin did not take it. */
  note(address: string): string | undefined {
    return this.notes.get(address)
  }

  /** Gives `mount`'s plugin what the user did; true once it took it. Nothing that was typed is kept or said here. */
  async act(mount: MountView, event: UiEvent): Promise<boolean> {
    const turn = ++this.acts
    this.say(mount.address)
    try {
      const took = (await this.host.link?.send(mount, event)) === true
      // Text that no handler hears is set all the same, as in the TUI.
      if (took || event.kind === "change") return true
      this.say(mount.address, `${label(mount.pluginName)} did not take that ${event.kind}`, turn)
    } catch (error) {
      this.say(mount.address, label(error instanceof Error ? error.message : String(error)), turn)
    }
    return false
  }

  /** `turn`: said only if nothing was done since. */
  private say(address: string, note?: string, turn = this.acts) {
    if (turn !== this.acts || this.notes.get(address) === note) return
    if (note === undefined) this.notes.delete(address)
    else if (this.mount(address)) this.notes.set(address, note)
    this.watch.changed()
  }

  // In the thread's place

  /** What has the thread's place: the idle screen, what the user opened, or a screen that came at once. */
  get page(): string | undefined {
    if (this.idle !== undefined && !this.host.cardWaits()) return this.idle
    return this.opened ?? this.now?.address
  }

  private get now(): MountView | undefined {
    return this.mounts("screen").find((mount) => mount.show === "now" && !this.dismissed.has(mount.address))
  }

  /** Whether the user asked for `page`: only then it takes the keys. */
  get asked(): boolean {
    return this.page !== undefined && this.page === this.opened && this.alone?.keys !== false
  }

  /** Opens the list, or mount `address`. */
  open(what: string = LIST, alone?: { keys: boolean }) {
    this.alone = alone
    this.idle = undefined
    this.opened = what
    this.watch.changed()
  }

  /** Shows mount `address` for its plugin; `keys`: it takes them. */
  show(address: string, keys: boolean) {
    this.open(address, { keys })
  }

  /** Whether closing the page goes to the list. */
  get fromList(): boolean {
    return this.page === this.opened && this.page !== LIST && this.alone === undefined
  }

  /** One back: from a mount to the list it was opened from, else the thread shows again. */
  back() {
    const { page } = this
    if (page === undefined) return
    if (page === this.idle) this.idle = undefined
    else if (page === this.opened) this.opened = this.fromList ? LIST : undefined
    else this.dismissed.add(page)
    this.watch.changed()
    this.waits()
  }

  /** Something else takes the thread's place. */
  leave() {
    if (this.page === undefined) return
    const { now } = this
    if (now) this.dismissed.add(now.address)
    this.opened = this.idle = undefined
    this.watch.changed()
  }

  /** Whether the idle screen shows. */
  get resting(): boolean {
    return this.idle !== undefined && this.page === this.idle
  }

  /** The user did something. True if that only ended the idle screen. */
  input(): boolean {
    const { resting } = this
    this.idle = undefined
    this.waits()
    if (resting) this.watch.changed()
    return resting
  }

  /** Counts again until nobody was there for long enough; only while a plugin has a screen for it. */
  private waits() {
    clearTimeout(this.idleTimer)
    this.idleTimer = undefined
    const screen = () => this.mounts("screen").find((mount) => mount.show === "idle")
    if (this.idle !== undefined || !screen()) return
    this.idleTimer = setTimeout(() => {
      this.idleTimer = undefined
      this.idle = this.host.cardWaits() ? undefined : screen()?.address
      if (this.idle === undefined) this.waits()
      else this.watch.changed()
    }, this.times.idle)
  }

  // Toasts

  shownToasts(): readonly MountView[] {
    return this.mounts("toast")
      .filter((mount) => this.toasts.get(mount.address)?.over === false)
      .slice(-MAX_TOASTS)
  }

  /** The pointer or the keys are in it: it stays until they are gone, and its time again. */
  hold(address: string, held: boolean) {
    const toast = this.toasts.get(address)
    if (!toast || toast.over) return
    clearTimeout(toast.timer)
    if (!held) this.count(toast)
  }

  dismissToast(address: string) {
    const toast = this.toasts.get(address)
    if (!toast) return
    clearTimeout(toast.timer)
    toast.over = true
    this.watch.changed()
  }

  private count(toast: Toast) {
    toast.timer = setTimeout(() => {
      toast.over = true
      this.watch.changed()
    }, this.times.toast)
  }

  // In the thread, and around it

  /** What the status line has: one with a target only while that thread shows. */
  status(): readonly MountView[] {
    const thread = this.host.thread()
    return this.mounts("status").filter((mount) => mount.target === "" || mount.target === thread)
  }

  /** The decorations and cards of the thread shown, whose chat is `transcript`. One whose entry this window has no row for is left out. */
  placed(transcript: Transcript): Placed {
    const { last } = this
    const mounts = this.mounts()
    if (last && last.of === transcript && last.items === transcript.items.length && last.mounts === mounts) return last.placed
    const placed = this.place(transcript)
    this.last = { of: transcript, items: transcript.items.length, mounts, placed }
    return placed
  }

  private inThread(): readonly MountView[] {
    const thread = this.host.thread()
    if (thread === undefined) return []
    return this.mounts().filter((mount) => (mount.slot === "decoration" || mount.slot === "card") && mount.target === thread)
  }

  private place(transcript: Transcript): Placed {
    const mounts = this.inThread().slice(0, MAX_PLACED)
    if (mounts.length === 0) return NOTHING
    const after = new Map<Item, MountView[]>()
    const end: MountView[] = []
    for (const mount of mounts) {
      const item = mount.at > 0 ? transcript.itemAtSeq(mount.at) : undefined
      if (item) after.set(item, [...(after.get(item) ?? []), mount])
      else if (mount.at === 0 && mount.slot === "card") end.push(mount)
    }
    return { after, end }
  }

  /** An event came to the thread shown: a mount may have waited for its row. */
  followed() {
    if (this.inThread().length === 0) return
    this.last = undefined
    this.watch.changed()
  }

  // Palettes and words

  isPicked(accent: AccentView): boolean {
    return this.picks[accent.kind] === keyOf(accent)
  }

  /** The accent of `kind` in use. One picked whose plugin is gone stays picked, and holds again once it is back. */
  accent(kind: AccentView["kind"]): AccentView | undefined {
    return this.accents().find((accent) => accent.kind === kind && this.isPicked(accent))
  }

  /** Picks `accent`; the one in use is given up. */
  pick(accent: AccentView) {
    const { [accent.kind]: _, ...others } = this.picks
    this.picks = this.isPicked(accent) ? others : { ...others, [accent.kind]: keyOf(accent) }
    try {
      localStorage.setItem(PICKS, JSON.stringify(this.picks))
    } catch {
      // Then it holds for this window only.
    }
    this.watch.changed()
  }

  /** This window's part ends: a new App has its own. */
  close() {
    clearTimeout(this.idleTimer)
    for (const toast of this.toasts.values()) clearTimeout(toast.timer)
  }

  /** Mounts or accents changed: what is gone is forgotten. */
  private changed() {
    this.sort()
    this.watch.changed()
  }

  private sort() {
    const live = new Set(this.mounts().map((mount) => mount.address))
    for (const address of this.notes.keys()) if (!live.has(address)) this.notes.delete(address)
    for (const address of this.dismissed) if (!live.has(address)) this.dismissed.delete(address)
    for (const [address, toast] of this.toasts) {
      if (live.has(address)) continue
      clearTimeout(toast.timer)
      this.toasts.delete(address)
    }
    for (const { address } of this.mounts("toast")) {
      if (this.toasts.has(address)) continue
      const toast: Toast = { over: false }
      this.toasts.set(address, toast)
      this.count(toast)
    }
    if (this.opened !== undefined && this.opened !== LIST && !live.has(this.opened)) this.opened = this.alone ? undefined : LIST
    if (this.idle !== undefined && !live.has(this.idle)) this.idle = undefined
    if (this.idleTimer === undefined) this.waits()
  }
}
