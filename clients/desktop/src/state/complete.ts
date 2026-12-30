// The menus over the composer: `/` for commands, `@` for files. The commands
// are the server's list, in the TUI's order (clients/tui/src/state/menu.ts);
// what the Rust core refuses (`gate/settings.rs`) is not offered, and typed
// it says so and is never sent to Claude as words. The files are matched as
// in the TUI (clients/tui/src/input/attach.ts); the core lists them.

import type { ServerLink as Link } from "../connection/link"
import type { Native } from "../connection/native"
import type { Command } from "../protocol"
import { MODES } from "./asks"
import { notHere, ownOf } from "./plugins"
import { Watch } from "./watch"

/** Where the composer writes: a thread, or on the home screen the folder of the next one. */
export interface Place {
  session_id?: string
  cwd?: string
}

/** One row of a menu. */
export interface Entry {
  key: string
  /** `/fork`, or a file's path. */
  name: string
  does: string
  /** Where it comes from, at the right; empty for a file. */
  source: string
  /** The heading over the first row of each group. */
  group?: string
  /** What Enter puts in the text; one that ends with a space is written on after, and not sent. */
  insert: string
}

export interface Menu {
  kind: "command" | "file"
  /** None while the list is on its way, or when it did not come: `note` says so. */
  entries: readonly Entry[]
  /** The chosen row; -1 for none: Enter then sends what is typed. */
  at: number
  /** How many match, when more than are listed. */
  total: number
  /** In place of rows, or under them: loading, nothing found, why not. */
  note?: string
}

/** What a choice does to the text: `text` takes the place of what is between `start` and `end`; `send`: it goes at once. */
export interface Replacement {
  start: number
  end: number
  text: string
  send: boolean
}

/** What becomes of a text that is sent. */
export type Route =
  | { kind: "send" }
  /** One of H7's commands: `command.run`; if the server says it is not its, it is sent. */
  | { kind: "run"; name: string; args: string; /** The user's own plugin or script that has it. */ own?: string }
  /** Not from this window: the words stay. */
  | { kind: "refused"; why: string }

/** The groups, in the order a name is resolved in, each with its heading. */
const GROUPS: Record<Command["source"], string> = {
  h7: "H7",
  script: "H7",
  skill: "Your commands",
  user: "Your commands",
  project: "Your commands",
  plugin: "Plugins",
  claude: "Claude Code",
}
const ORDER = Object.keys(GROUPS)

/** Which of H7's own commands work here, and whether they take words after them. */
export type Here = Readonly<Record<string, "none" | "some">>

/** H7's own commands that work here (`gate/settings.rs`; those of the user's plugins all do), and whether they take words after them. */
const HERE: Here = {
  clear: "none",
  resume: "none",
  pin: "none",
  unpin: "none",
  fork: "some",
  group: "some",
  rename: "some",
  tag: "some",
  model: "some",
  usage: "some",
  wt: "some",
  // What it does to the thread is said, and asked, in its list only.
  backend: "none",
  // The app's own list of modes, never the plugin's, which has bypass mode.
  mode: "some",
  plugin: "some",
  plugins: "some",
  dispatch: "some",
}

/**
 * On H7 0.6 the commands of the TUI's own (clients/tui/src/connection/sdk)
 * that the page does not have yet. The server lists none of them, so typed
 * they would go to the agent as words.
 */
const NOT_YET: ReadonlySet<string> = new Set(["effort"])

/** On the H7 0.6 link, its built-ins run here too (`src-tauri/src/wire/gate.rs`); `/plugin` is above. */
const HERE_06: Here = { ...HERE, help: "none", version: "none", log: "some", model: "none" }

/** The commands of H7's own that work on `link`'s server. */
export function hereOf(link: { readonly catalog?: unknown }): Here {
  return link.catalog === undefined ? HERE : HERE_06
}

/** Commands H7 runs itself; the others are Claude Code's. */
const ours = (command: Command) => command.source === "h7" || command.source === "script"

/** Whether the menu has `command`: of H7's own only what works here, and on the `home` screen only what needs no thread. */
const offered = (command: Command, home: boolean, here: Here = HERE) => !ours(command) || ((Object.hasOwn(here, command.name) || ownOf(command) !== undefined) && (!home || (command.name === "resume" && ownOf(command) === undefined)))

/** Where it comes from: the plugin (`chats` of `chats/src/init.luau`), else `source · detail`. */
function origin({ source, detail }: Command): string {
  const plugin = source === "script" ? /^([^\\/]+)[\\/]/.exec(detail ?? "")?.[1] : undefined
  return plugin ?? (detail ? `${source} · ${detail}` : source)
}

/** True for a row whose `claude:` name the server sends Claude as `sends`. */
const renamed = (command: Command) => command.sends !== undefined && command.sends !== command.name

/**
 * What is at the right of a row: the origin, and for a shared name whether
 * this one runs. The TUI also sends a row that does not run to Claude, as
 * typed, where the server marks it; here nothing carries that choice past
 * `routeOf`, so such a row is shadowed like the others.
 */
export function tag(command: Command, all: readonly Command[]): string {
  if (!command.runs) return `${origin(command)} · shadowed`
  if (renamed(command)) return `${origin(command)} · sends /${command.sends}`
  return all.some((c) => c !== command && c.name === command.name) ? `${origin(command)} · runs` : origin(command)
}

/** The word being typed when the text is a bare `/word`. */
export function query(text: string): string | undefined {
  return text.startsWith("/") && !/\s/.test(text) ? text.slice(1) : undefined
}

/** Commands whose name starts with `typed`, then those containing it. */
export function filter(commands: readonly Command[], typed: string): Command[] {
  const q = typed.toLowerCase()
  const named = commands.map((command) => ({ command, name: command.name.toLowerCase() }))
  const starts = named.filter(({ name }) => name.startsWith(q))
  const contains = named.filter(({ name }) => !name.startsWith(q) && name.includes(q))
  return [...starts, ...contains].map(({ command }) => command)
}

/** The commands by group; those starting with what is typed first, and in its group a name that is exactly that before the others. */
export function grouped(commands: readonly Command[], typed = ""): Command[] {
  const q = typed.toLowerCase()
  const rank = (c: Command) => (c.name.toLowerCase().startsWith(q) ? 0 : ORDER.length) + ORDER.indexOf(c.source)
  const exact = (c: Command) => (!q ? 2 : c.name === typed ? 0 : c.name.toLowerCase() === q ? 1 : 2)
  return [...commands].sort((a, b) => rank(a) - rank(b) || exact(a) - exact(b))
}

/** The command named exactly what is typed, in the same case as the server matches it, or -1. */
export const exactOnly = (commands: readonly Command[], typed: string): number => commands.findIndex((c) => c.name === typed)

/** Where the choice starts: on the command named what is typed, in the same case before any other, else on the first. */
export function exactAt(commands: readonly Command[], typed: string): number {
  const at = exactOnly(commands, typed)
  const q = typed.toLowerCase()
  return at >= 0 ? at : Math.max(0, commands.findIndex((c) => c.name.toLowerCase() === q))
}

/**
 * Where it starts for what is typed so far: `/claude:review` in full, of a
 * command the list has as `/review` or not yet, has no row of its own. It is
 * sent as typed, not as a longer row, so none is chosen.
 */
const startAt = (commands: readonly Command[], typed: string) => (/^claude:./i.test(typed) ? exactOnly : exactAt)(commands, typed)

/** The same row in another list: by what it sends, as shadowing can rename Claude's `/review` to `/claude:review` from one to the next. */
const sameCommand = (a: Command, b: Command) => (a.sends ?? a.name) === (b.sends ?? b.name) && a.source === b.source && a.detail === b.detail

/** `/name args`, split; none when `text` is no command. */
export function parseCommand(text: string): { name: string; args: string } | undefined {
  const match = /^\/(\S+)(?:\s+([\s\S]*))?$/.exec(text)
  return match ? { name: match[1]!, args: (match[2] ?? "").trim() } : undefined
}

/** The mode `/mode word` sets, in any case as in the TUI; none that the app may not set. */
export const modeOf = (word: string) => MODES.find((mode) => mode.toLowerCase() === word.toLowerCase())

const noMode = (word: string) =>
  word.toLowerCase() === "bypasspermissions" ? "The app never turns approvals off: bypass mode is for the terminal window only" : `The mode is one of ${MODES.join(", ")}`

/**
 * What is done with `text`, by the server's list. A name nobody has is
 * text: `/usr/bin is full`. `home`: there is no thread yet, so of H7's
 * commands only `/resume` can run.
 */
export function routeOf(text: string, commands: readonly Command[], home = false, here: Here = HERE): Route {
  const parsed = parseCommand(text)
  const runs = parsed && commands.find((command) => command.runs && command.name === parsed.name)
  if (here === HERE_06 && parsed && !runs && NOT_YET.has(parsed.name)) return { kind: "refused", why: `/${parsed.name} is not in the app yet: it runs in the terminal window` }
  // On 0.6 the server runs a plugin's command, with or without a thread.
  if (here === HERE_06 && parsed && runs?.source === "plugin") return { kind: "run", ...parsed, own: "its plugin" }
  if (!parsed || !runs || !ours(runs)) return { kind: "send" }
  const { name, args } = parsed
  const own = ownOf(runs)
  const words = Object.hasOwn(here, name) ? here[name] : undefined
  if (own === undefined && words === undefined) return { kind: "refused", why: `/${name} runs in the terminal window only` }
  if (home && !offered(runs, home, here)) return { kind: "refused", why: `/${name} needs a thread: write a message first` }
  if (own !== undefined) return { kind: "run", name, args, own }
  const why = name === "plugin" ? notHere(args) : name === "mode" && args !== "" && modeOf(args) === undefined ? noMode(args) : undefined
  if (why !== undefined) return { kind: "refused", why }
  if (words === "none" && args !== "") return { kind: "refused", why: `/${name} takes nothing after it` }
  return { kind: "run", name, args }
}

/** The `@query` that `before`, the text up to the caret, ends with. */
export function mentionAt(before: string): string | undefined {
  return /(?:^|\s)@([^\s"]*)$/.exec(before)?.[1]
}

/**
 * The files matching `query` (its letters are in the path, in that order),
 * best first: a match in the file's name, letters together, shorter paths.
 */
export function fuzzy(query: string, files: readonly string[]): readonly string[] {
  const q = query.toLowerCase()
  if (!q) return files
  const scored: { file: string; score: number }[] = []
  for (const file of files) {
    const lower = file.toLowerCase()
    let at = 0
    let score = 0
    let last = -2
    for (const c of q) {
      const found = lower.indexOf(c, at)
      if (found === -1) {
        score = -1
        break
      }
      score += found === last + 1 ? 3 : 1
      last = found
      at = found + 1
    }
    if (score < 0) continue
    const name = lower.slice(lower.lastIndexOf("/") + 1)
    // The letters together anywhere count as together.
    if (lower.includes(q)) score = Math.max(score, 1 + 3 * (q.length - 1)) + 5
    if (name.includes(q)) score += 20
    if (name.startsWith(q)) score += 10
    // The name itself, before its extension.
    if (name.split(".")[0] === q) score += 15
    scored.push({ file, score: score * 100 - file.length })
  }
  return scored.sort((a, b) => b.score - a.score).map((s) => s.file)
}

/** `@path`, quoted when it has spaces. */
const mention = (path: string): string => (/\s/.test(path) ? `@"${path}"` : `@${path}`)

/** The commands of a place, as the server lists them. */
export class Commands {
  /** The list came, went, or failed. */
  readonly watch = new Watch()
  /** Of the place last asked for; see `of`. */
  list: readonly Command[] | undefined
  /** Why it did not come. */
  problem: string | undefined
  /** How long after a `busy` (its plugins still start, or run) the server is asked once more. */
  retryMs = 1000
  /** The place `list` is of, or is asked for. */
  private at: string | undefined
  /** The request on its way for `at`: who asks meanwhile waits for the same. */
  private pending: Promise<void> | undefined

  constructor(private readonly link: Link) {}

  /** The commands of H7's own that work on this link's server. */
  get here(): Here {
    return hereOf(this.link)
  }

  get loading(): boolean {
    return this.pending !== undefined
  }

  /** The list, if it is of `place`. */
  of(place: Place): readonly Command[] | undefined {
    return this.at === keyOf(place) ? this.list : undefined
  }

  /** Asks for the list of `place`, keeping one it has until the new one is there; without a folder there is none. It never rejects. */
  load(place: Place): Promise<void> {
    const { session_id, cwd } = place
    if (cwd === undefined) return Promise.resolve()
    const at = keyOf(place)
    if (at === this.at && this.pending) return this.pending
    if (at !== this.at) {
      this.at = at
      this.list = undefined
    }
    this.problem = undefined
    const pending: Promise<void> = this.ask({ type: "commands.list", cwd, ...(session_id !== undefined ? { session_id } : {}) }, () => this.pending === pending).then(
      (commands) => {
        if (this.pending !== pending) return
        this.pending = undefined
        this.list = commands
        this.watch.changed()
      },
      (error: Error) => {
        if (this.pending !== pending) return
        this.pending = undefined
        this.problem = error.message
        this.watch.changed()
      },
    )
    this.pending = pending
    this.watch.changed()
    return pending
  }

  private async ask(request: { type: "commands.list"; cwd: string; session_id?: string }, wanted: () => boolean): Promise<readonly Command[]> {
    try {
      return (await this.link.request(request)).commands
    } catch (error) {
      if ((error as { code?: string }).code !== "busy") throw error
      await new Promise((resolve) => setTimeout(resolve, this.retryMs))
      if (!wanted()) throw error
      return (await this.link.request(request)).commands
    }
  }

  /** Another thread shows, or the link dropped: its list says nothing any more. */
  clear() {
    this.at = undefined
    this.pending = undefined
    this.list = undefined
    this.problem = undefined
    this.watch.changed()
  }
}

const keyOf = ({ session_id, cwd }: Place) => JSON.stringify([session_id, cwd])

/** The most files a menu has. */
const FILE_ROWS = 50
/** How long a folder's files are good for. */
const FILES_MS = 10_000

/** What the menu is open for. */
interface Open {
  kind: Menu["kind"]
  place: Place
  /** The word after the `/` or the `@`. */
  typed: string
  /** What a choice replaces. */
  start: number
  end: number
  /** The text that opened it: Esc closes the menu for as long as it is that. */
  text: string
}

/**
 * The menu that is open, if one is. The composer tells it what is typed and
 * hands it the keys first: `move` for Up and Down, `choose` for Enter and
 * Tab, `close` for Esc. After a `choose` that gives nothing, a menu that is
 * still open has taken the key and says why in `note`; one that closed has
 * not, and Enter sends the text as it is.
 */
export class Complete {
  readonly watch = new Watch()
  menu: Menu | undefined
  private open: Open | undefined
  /** The rows of a `/` menu, as its entries. */
  private rows: readonly Command[] = []
  /** Esc closed it on this (see `sameText`). */
  private closed: Open | undefined
  /** The folder last listed; `why`: it was refused. */
  private known: { folder: string; at: number; files: readonly string[]; more: boolean; why?: string } | undefined
  /** The folder being listed: one at a time, as the core walks no two. */
  private looking: string | undefined

  constructor(
    readonly commands: Commands,
    private readonly native: Native,
    private readonly now: () => number = Date.now,
  ) {
    commands.watch.on(() => this.listed())
  }

  /** The text or the caret changed, by the user. Opens, narrows or closes the menu. */
  typed(text: string, caret: number, place: Place) {
    const before = this.open
    const open = openFor(text, caret, place)
    if (!open || !sameText(open, this.closed)) this.closed = undefined
    if (!open || this.closed) return this.shut()
    this.open = open
    const same = sameText(open, before)
    if (open.kind === "command") {
      // Asked again each time it opens: Claude and the plugins add commands as they start.
      if (before?.kind !== "command" || this.commands.of(place) === undefined) void this.commands.load(place)
      // Whoever heard that the list is asked for may have closed it.
      if (this.open === open) this.drawCommands(same)
    } else {
      this.look(open.place.cwd, before?.kind !== "file")
      this.drawFiles(same)
    }
  }

  /** Moves the choice by `step` rows, not past the ends. */
  move(step: number) {
    if (!this.menu || this.menu.entries.length === 0) return
    this.show({ ...this.menu, at: Math.min(this.menu.entries.length - 1, Math.max(0, this.menu.at + step)) })
  }

  /** What the chosen row (or row `at`, clicked) puts in; `tab`: to write on after it, so it is not sent. Closes the menu, but on a row that cannot be chosen. */
  choose(tab: boolean, at = this.menu?.at ?? -1): Replacement | undefined {
    const { menu, open } = this
    if (!menu || !open) return undefined
    // With no row chosen Tab takes the first, and Enter sends what is typed.
    const row = at < 0 && tab ? 0 : at
    const entry = menu.entries[row]
    if (!entry) {
      if (!tab) this.shut()
      return undefined
    }
    const command = open.kind === "command" ? this.rows[row] : undefined
    // It would run the command that shadows it.
    if (command && !command.runs) {
      this.show({ ...menu, at: row, note: `This ${entry.name} is shadowed: another command of that name runs` })
      return undefined
    }
    this.shut()
    const { start, end } = open
    return { start, end, text: tab ? `${entry.insert.trimEnd()} ` : entry.insert, send: !tab && command !== undefined && !entry.insert.endsWith(" ") }
  }

  /** Closes the menu until the text is another. */
  close() {
    this.closed = this.open
    this.shut()
  }

  private shut() {
    this.open = undefined
    this.show(undefined)
  }

  private show(menu: Menu | undefined) {
    if (menu === this.menu) return
    this.menu = menu
    this.watch.changed()
  }

  /** The command list came, went or failed. */
  private listed() {
    if (this.open?.kind !== "command") return
    const { commands } = this
    // The link dropped or another thread shows. What is typed next asks again.
    if (!commands.loading && !commands.list && commands.problem === undefined) return this.shut()
    this.drawCommands(true)
  }

  /** `held`: only the list may have changed, so the chosen row stays chosen. */
  private drawCommands(held: boolean) {
    const { place, typed } = this.open!
    const note = (text: string) => {
      this.rows = []
      this.show({ kind: "command", entries: [], at: -1, total: 0, note: text })
    }
    if (place.cwd === undefined) return note("Choose a folder first")
    const all = this.commands.of(place)
    if (!all) return note(this.commands.problem === undefined ? "Looking for commands" : `Could not list the commands: ${this.commands.problem}`)
    const home = place.session_id === undefined
    const here = this.commands.here
    const rows = grouped(filter(all.filter((command) => offered(command, home, here)), typed), typed)
    if (rows.length === 0) {
      // One that is left out says why, once it is typed in full.
      const route = routeOf(`/${typed}`, all, home, here)
      if (route.kind === "refused") return note(route.why)
      this.rows = []
      return this.show(undefined)
    }
    const before = held && this.menu?.kind === "command" && this.menu.entries.length > 0 ? this.menu : undefined
    const chosen = before && this.rows[before.at]
    let at = chosen ? rows.findIndex((command) => sameCommand(command, chosen)) : -1
    // The row gone, another is chosen only if it is named exactly what is
    // typed: Enter would put a longer name in place of it.
    if (at < 0) at = before ? exactOnly(rows, typed) : startAt(rows, typed)
    this.rows = rows
    this.show({ kind: "command", entries: rows.map((command, i) => entryOf(command, all, rows[i - 1])), at, total: rows.length })
  }

  /** Asks for the files of `folder`, unless those it has will do; `opens`: a refusal is asked about again. */
  private look(folder: string | undefined, opens: boolean) {
    if (folder === undefined || this.looking !== undefined) return
    const { known } = this
    if (known?.folder === folder && (known.why !== undefined ? !opens : this.now() - known.at < FILES_MS)) return
    this.looking = folder
    const done = (answer: { files: readonly string[]; more: boolean; why?: string }) => {
      this.looking = undefined
      // Files of a moment ago are better than none.
      const kept = answer.why !== undefined && known?.folder === folder && known.why === undefined ? known : answer
      this.known = { ...kept, folder, at: this.now() }
      if (this.open?.kind !== "file") return
      // Another folder was chosen meanwhile.
      if (this.open.place.cwd !== folder) this.look(this.open.place.cwd, true)
      this.drawFiles(true)
    }
    this.native.listFiles(folder).then(
      // A line break in a name would be one in the message.
      ({ files, more }) => done({ files: files.filter((file) => !/\p{Cc}/u.test(file)), more }),
      // The core rejects with a plain record, not with an Error.
      (error: { message?: string } | null) => done({ files: [], more: false, why: error?.message ?? "try again" }),
    )
  }

  private drawFiles(held: boolean) {
    const { place, typed } = this.open!
    const note = (text: string) => this.show({ kind: "file", entries: [], at: -1, total: 0, note: text })
    if (place.cwd === undefined) return note("Choose a folder first")
    const known = this.known?.folder === place.cwd ? this.known : undefined
    if (!known) return note("Looking for files")
    if (known.why !== undefined) return note(`Could not list the files: ${known.why}`)
    const found = fuzzy(typed, known.files)
    // The walk ended by its number of files, or by time: then maybe before the first.
    const few = known.files.length === 0 ? "The folder took too long to read" : `Only the first ${known.files.length} files are looked at: the folder has more`
    const more = known.more ? { note: few } : {}
    if (found.length === 0) return this.show(known.more ? { kind: "file", entries: [], at: -1, total: 0, ...more } : undefined)
    const files = found.slice(0, FILE_ROWS)
    const chosen = held && this.menu?.kind === "file" ? this.menu.entries[this.menu.at]?.name : undefined
    const at = Math.max(0, chosen === undefined ? 0 : files.indexOf(chosen))
    this.show({ kind: "file", entries: files.map((file) => ({ key: file, name: file, does: "", source: "", insert: `${mention(file)} ` })), at, total: found.length, ...more })
  }
}

/** Whether the menu is open for the same: at most the list or the caret is another. */
const sameText = (a: Open, b: Open | undefined) => a.kind === b?.kind && a.text === b.text && keyOf(a.place) === keyOf(b.place)

/** The menu `text` asks for with the caret at `caret`: `/` while it is one bare `/word`, `@` for the word up to the caret. */
function openFor(text: string, caret: number, place: Place): Open | undefined {
  const name = query(text)
  if (name !== undefined) return { kind: "command", place, typed: name, start: 0, end: text.length, text }
  const before = text.slice(0, caret)
  const file = mentionAt(before)
  if (file === undefined) return undefined
  return { kind: "file", place, typed: file, start: caret - file.length - 1, end: caret, text: before }
}

/** The row of `command`, after that of `above`. */
function entryOf(command: Command, all: readonly Command[], above: Command | undefined): Entry {
  const { name, source, detail, description } = command
  const group = GROUPS[source]
  return {
    key: JSON.stringify([source, detail, name, command.runs]),
    name: `/${name}`,
    does: description,
    source: tag(command, all),
    ...(above && GROUPS[above.source] === group ? {} : { group }),
    insert: `/${name}`,
  }
}

/** The most and the least height of the menu's list, and what a list is worth showing in. */
const LIST_MOST = 426
const LIST_LEAST = 64

/**
 * How high the menu's list may be, which stands over the text box: `end` is
 * where the menu ends, `rest` what of it is not the list, `bar` the end of
 * the top bar. It covers that only when there is no room for two rows.
 */
export function listHeight(end: number, rest: number, bar: number): number {
  const room = end - rest - bar
  return Math.floor(Math.min(LIST_MOST, room >= LIST_LEAST ? room : Math.max(0, Math.min(LIST_LEAST, end - rest))))
}

/** The ids of the menu's listbox and of its rows. */
export const LIST = "complete-list"
export const rowId = (at: number) => `complete-${at}`

/** What the text box says of the menu to a screen reader, for its `combobox` role. */
export const menuAria = (menu: Menu | undefined) => {
  const rows = menu !== undefined && menu.entries.length > 0
  return {
    "aria-autocomplete": "list" as const,
    "aria-expanded": rows,
    "aria-controls": rows ? LIST : undefined,
    "aria-activedescendant": rows && menu.at >= 0 ? rowId(menu.at) : undefined,
  }
}

/** The foot's count: `8 of 19 commands, more below`; `seen` rows are in view, `below`: and more after them. */
export function countOf(menu: Menu, seen: number, below: boolean): string {
  const what = menu.kind === "file" ? "file" : "command"
  const all = `${menu.total} ${what}${menu.total === 1 ? "" : "s"}`
  return `${seen < menu.total ? `${seen} of ${all}` : all}${below ? ", more below" : ""}`
}
