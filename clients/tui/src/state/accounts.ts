// The accounts of a provider as the window shows them: the name in the
// status line, the picker `/account` opens, and the question the server
// wants answered before a conversation goes to another account. Only the
// user moves a thread: nothing here opens by itself, and nothing names
// another account because one is at its limit. The server decides about
// every move; the picker shows its reason when it refuses one.

import type { Account, LimitsEvent } from "../connection/port"
import type { Key } from "../input/key"
import { timeAhead } from "../view/text"
import { Picker } from "./picker"

/** What a login is called when the server's list does not have it. An id is never shown. */
export const UNKNOWN_ACCOUNT = "unknown account"

/** Rows a page key moves in the picker. */
const PAGE = 8

/** The provider of a login: `claude.k7fm2q9x` is one of `claude`'s. */
export const providerOf = (login: string): string => login.split(".", 1)[0]!

/** Whether `login` is its provider's main one. */
export const isMain = (login: string): boolean => !login.includes(".")

/** The accounts the user can choose on `login`'s provider: not the removed ones, but the thread's own always. */
export function choices(accounts: readonly Account[], login: string): Account[] {
  const provider = providerOf(login)
  const out = accounts.filter((a) => a.backend === provider && (!a.removed || a.id === login))
  if ((out.length > 0 || !isMain(login)) && !out.some((a) => a.id === login)) {
    out.push({ id: login, backend: provider, name: UNKNOWN_ACCOUNT, state: "missing", billing: "unknown", isDefault: false, removed: true })
  }
  return out
}

/**
 * The account the status line names: none for a provider with one login.
 * `accounts` is undefined until the server's list was read.
 */
export function shownAccount(accounts: readonly Account[] | undefined, login: string | undefined): { name: string; removed: boolean } | undefined {
  if (accounts === undefined || login === undefined) return undefined
  if (isMain(login) && !accounts.some((a) => a.backend === login && a.id !== login && !a.removed)) return undefined
  const mine = accounts.find((a) => a.id === login)
  if (mine) return { name: mine.name, removed: mine.removed }
  return { name: isMain(login) ? "Main" : UNKNOWN_ACCOUNT, removed: false }
}

/** What is wrong with an account, in a few words; nothing when it looks fine or nobody knows. */
export function trouble(a: Account): string | undefined {
  if (a.removed) return "removed"
  if (a.state === "signed_out") return "signed out"
  if (a.state === "not_ready") return "login not finished"
  if (a.state === "missing") return "folder missing"
  return undefined
}

/** What choosing `a` does, or why it cannot be chosen. A signed out main login can be: it may be paid in ways H7 does not see. */
export function rowSays(a: Account, login: string): string {
  const wrong = trouble(a)
  const words = a.id === login ? ["this thread is on it"] : wrong === undefined || isMain(a.id) ? ["moves this thread here"] : []
  if (wrong !== undefined) words.push(wrong)
  if (a.isDefault) words.push("new threads start on it")
  if (a.billing === "per_token") words.push("billed per token")
  return words.join(" · ")
}

export type AccountStep = { kind: "none" } | { kind: "close" } | { kind: "pick"; id: string }
const NONE: AccountStep = { kind: "none" }
const CLOSE: AccountStep = { kind: "close" }

/** What the server is asked and said, for the picker and the question alike. */
interface Asking {
  /** The login being asked for: the keys wait until the server answers. */
  busy?: string
  /** Why the last one was refused, in the server's words; the next key clears it. */
  refusal?: string
}

/** The picker `/account` opens. */
export class AccountPicker implements Asking {
  busy?: string
  refusal?: string
  private list: Picker<Account>

  constructor(
    /** The thread it moves. */
    readonly thread: string,
    accounts: readonly Account[],
    /** The login the thread is on. */
    public login: string,
  ) {
    this.list = AccountPicker.over(choices(accounts, login))
    this.select(login)
  }

  /** The filter matches names: nobody types an id. */
  private static over(accounts: Account[]): Picker<Account> {
    return new Picker(accounts, (a, filter) => a.name.toLowerCase().includes(filter))
  }

  private select(id: string | undefined): void {
    const at = this.list.visible().findIndex((a) => a.id === id)
    if (at >= 0) this.list.selected = at
  }

  /**
   * Takes the server's list again: the filter stays, and so does the highlight
   * while its account is there. Without it nothing is highlighted until the
   * next choice, so that Enter never takes another account.
   */
  adopt(accounts: readonly Account[], login: string): void {
    const before = this.list
    const held = before.chosen()?.id
    this.login = login
    this.list = AccountPicker.over(choices(accounts, login))
    this.list.filter = before.filter
    this.list.selected = this.rows.findIndex((a) => a.id === held)
  }

  get filter(): string {
    return this.list.filter
  }

  /** Every account it offers. */
  get all(): readonly Account[] {
    return this.list.items
  }

  /** Those the filter leaves. */
  get rows(): readonly Account[] {
    return this.list.visible()
  }

  get selected(): number {
    return this.list.selected
  }

  /** Typed or pasted into the filter. */
  typeChar(c: string): void {
    if (this.busy !== undefined) return
    this.refusal = undefined
    this.list.typeChar(c)
  }

  key(key: Key): AccountStep {
    if (key.name === "escape") return CLOSE
    if (this.busy !== undefined) return NONE
    this.refusal = undefined
    switch (key.name) {
      case "up":
        this.list.moveBy(-1)
        return NONE
      case "down":
        this.list.moveBy(1)
        return NONE
      case "pageup":
        this.list.moveBy(-PAGE)
        return NONE
      case "pagedown":
        this.list.moveBy(PAGE)
        return NONE
      case "home":
        this.list.moveBy(-Infinity)
        return NONE
      case "end":
        this.list.moveBy(Infinity)
        return NONE
      case "backspace":
        this.list.backspace()
        return NONE
      case "enter": {
        const chosen = this.list.chosen()
        return chosen ? { kind: "pick", id: chosen.id } : NONE
      }
      case "char": {
        if (!key.char || key.ctrl || key.alt) return NONE
        // A number chooses one of the first nine, until something is typed.
        const n = /^[1-9]$/.test(key.char) && this.list.filter === "" ? Number(key.char) : 0
        if (n > 0 && n <= this.rows.length) this.list.moveBy(n - 1 - this.list.selected)
        else this.list.typeChar(key.char)
        return NONE
      }
      default:
        return NONE
    }
  }
}

let asks = 0

/** The question before a conversation goes to another account, or before somebody else may pay. */
export class AccountAsk implements Asking {
  busy?: string
  refusal?: string
  /** Its own number: a longer list asks again, as another question. */
  readonly serial = ++asks
  /** The highlighted button: yes first. */
  yes = true
  /** The first row of the text shown, and how many do not fit (`ui/accounts` counts them). */
  top = 0
  hidden = 0

  constructor(
    readonly thread: string,
    /** The account the text would go to. */
    readonly to: string,
    /** What the server asks (`needs_ok`): ids of accounts, and sentences about settings files. Sent back whole. */
    readonly needsOk: readonly string[],
    /** What `to` last reported of its limits. */
    readonly limits?: LimitsEvent,
  ) {}

  /** Moves the text or the highlight, answers yes, or closes (which is no). */
  key(key: Key): AccountStep {
    if (key.name === "escape") return CLOSE
    if (this.busy !== undefined) return NONE
    this.refusal = undefined
    const c = key.name === "char" && !key.ctrl && !key.alt ? key.char?.toLowerCase() : undefined
    if (c === "n") return CLOSE
    if (c === "y") return { kind: "pick", id: this.to }
    if (key.name === "enter") return this.yes ? { kind: "pick", id: this.to } : CLOSE
    if (key.name === "left") this.yes = true
    else if (key.name === "right") this.yes = false
    else if (key.name === "tab") this.yes = !this.yes
    else if (key.name === "up" || key.name === "pageup") this.scroll(key.name === "up" ? -1 : -PAGE)
    else if (key.name === "down" || key.name === "pagedown") this.scroll(key.name === "down" ? 1 : PAGE)
    return NONE
  }

  /** Up and down read a text that does not fit. */
  private scroll(by: number): void {
    this.top = Math.max(0, Math.min(this.hidden, this.top + by))
  }
}

/** `a`, `a and b`, `a, b and c`. */
function listed(names: readonly string[]): string {
  return names.length < 2 ? (names[0] ?? "") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`
}

/** What the question says and what its buttons are called, for the thread on `login`. `named` gives a provider its name. */
export function askWords(
  ask: AccountAsk,
  accounts: readonly Account[],
  login: string | undefined,
  named: (provider: string) => string,
  now: number,
): { title: string; text: string[]; yes: string; no: string } {
  const known = (id: string) => accounts.find((a) => a.id === id)
  const nameOf = (id: string) => known(id)?.name ?? (isMain(id) ? "Main" : UNKNOWN_ACCOUNT)
  const target = nameOf(ask.to)
  const provider = providerOf(ask.to)
  /** A source: its provider too when that is another one's, and that it was removed: a new account can have its name. */
  const source = (id: string) => {
    const removed = known(id)?.removed
    if (providerOf(id) === provider) return `${nameOf(id)}${removed ? " (removed)" : ""}`
    const several = accounts.some((a) => a.backend === providerOf(id) && !isMain(a.id))
    return several ? `${named(providerOf(id))} (${nameOf(id)}${removed ? ", removed" : ""})` : named(providerOf(id))
  }
  // An id has no space; what the server says about a settings file is a sentence.
  const from = ask.needsOk.filter((q) => !q.includes(" "))
  const settings = ask.needsOk.filter((q) => q.includes(" "))
  const text: string[] = []
  if (from.length > 0) {
    const cost =
      accounts.find((a) => a.id === ask.to)?.billing === "per_token"
        ? `${target} is billed per token.`
        : "The first answer uses more of the limit, or paid extra usage if that is on."
    text.push(
      `Your next message also sends this conversation, including commands and file contents, from ${listed(from.map(source))} to ${target}. ` +
        `If ${target} belongs to an organisation, its admins may be able to read it. ${target} may keep notes from it for this project. ${cost}`,
    )
  }
  text.push(...settings)
  const l = ask.limits
  if (l?.limited && (l.resets_at_ms === undefined || l.resets_at_ms > now)) {
    text.push(`${target} has reached its limit${l.resets_at_ms === undefined ? "" : ` until ${timeAhead(l.resets_at_ms, now)}`}.`)
  }
  const whole = `${named(provider)} (${target})`
  if (login === ask.to) return { title: `Go on with ${whole}?`, text, yes: "Go on", no: "Not now" }
  return { title: `Move this thread to ${whole}?`, text, yes: "Move", no: login === undefined ? "Stay" : `Stay on ${source(login)}` }
}

/** What `/account` says when the provider has one login: there is nothing to choose. */
export function oneLogin(accounts: readonly Account[], login: string, named: (provider: string) => string): string | undefined {
  const rows = choices(accounts, login)
  if (rows.length === 0) return "This agent has one login here. H7 cannot add another."
  if (rows.length > 1 || !isMain(login)) return undefined
  return `${named(login)} has one login here. Add another on the computer H7 runs on: h7 account add ${login} <name>`
}
