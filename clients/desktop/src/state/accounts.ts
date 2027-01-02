// The accounts of a coding agent, as the window lists them (`/account`). Only
// the user moves a chat: nothing here opens by itself, and nothing names
// another account because one is at its limit. The core asks before every
// move, in a dialog the page cannot draw, and the server decides about it.

import { isMain, providerOf, UNKNOWN_ACCOUNT } from "../connection/sdk/catalog"
import type { Account } from "../model"
import type { App } from "./app"
import type { Row } from "./models"

/** The accounts a chat on `login` can go to: its provider's, but for the removed ones. */
export const choices = (accounts: readonly Account[], login: string): Account[] => accounts.filter((a) => a.backend === providerOf(login) && !a.removed)

/** What is wrong with an account, in a few words; nothing when it looks fine or nobody knows. */
function trouble({ state }: Account): string | undefined {
  if (state === "signed_out") return "signed out"
  if (state === "not_ready") return "login not finished"
  if (state === "missing") return "folder missing"
  return undefined
}

/** The rows of the list. A signed out main login can be chosen: it may be paid in ways H7 does not see. */
export function accountRows(accounts: readonly Account[], login: string): Row[] {
  return choices(accounts, login).map((a) => {
    const wrong = trouble(a)
    const words = a.id === login ? [] : wrong === undefined || isMain(a.id) ? ["takes over this chat from your next message"] : []
    if (wrong !== undefined) words.push(wrong)
    if (a.isDefault) words.push("new chats start on it")
    if (a.billing === "per_token") words.push("billed per token")
    return { id: a.id, label: a.name, help: words.join(" · ") }
  })
}

/** Names are one whatever their capitals and spaces are, as on the server. */
const plain = (name: string) => name.normalize("NFC").toLowerCase().split(/\s+/).filter(Boolean).join(" ")

/** What `/account` does with other words in the terminal. */
const TERMINAL = /^(all|list|default|fresh|agree)(\s|$)/i

/** How often, and how far apart, a chat's login is looked for. */
const LOGIN_TRIES = 100
const LOGIN_MS = 50

/**
 * `/account`: opens the list of accounts this chat can go on with; with a
 * name after it, that one is chosen in it. It never rejects: a failure is told.
 */
export async function pickAccount(app: App, words = ""): Promise<void> {
  const thread = app.session.info?.session_id
  if (thread === undefined) return
  const { link } = app
  const shown = () => app.session.info?.session_id === thread && app.session.viewing === undefined
  try {
    const accounts = await link.readAccounts()
    // Another chat shows by now.
    if (!shown()) return
    // Of a thread that was started just now the server says it a moment later.
    for (let n = 0; link.loginOf(thread) === undefined && n < LOGIN_TRIES; n++) {
      await new Promise((resolve) => setTimeout(resolve, LOGIN_MS))
      if (!shown()) return
    }
    const login = link.loginOf(thread)
    if (login === undefined) throw new Error("the server has not said which account this chat is on")
    const rows = accountRows(accounts, login)
    const agent = link.catalog.providers().find(({ id }) => id === providerOf(login))?.label || providerOf(login)
    // Alone, it is still worth a list that can add another.
    if (rows.length < 2 && rows.every(({ id }) => id === login) && !(rows.length === 1 && app.native.addAccount)) {
      const more = rows.length === 0 ? "H7 cannot add another." : `Add another in a terminal on the computer H7 runs on: h7 account add ${providerOf(login)} <name>`
      return app.tells.tell(`${agent} has one login here. ${more}`, "info")
    }
    const name = plain(words)
    const row = name === "" ? undefined : rows.find(({ label }) => plain(label) === name)
    if (name !== "" && row === undefined) {
      throw new Error(TERMINAL.test(words) ? `/account ${words} runs in the terminal window only` : `no ${agent} account is called "${words}": /account lists them`)
    }
    app.models.open("account", rows, login)
    // Whether each login is saved takes a while: the rows say it once it is known.
    if (row === undefined) return void link.readAccounts(providerOf(login)).catch(() => {})
    await app.models.choose(row.id)
  } catch (error) {
    if (shown()) app.tells.tell(`Could not choose the account: ${(error as Error).message}`, "warn")
  }
}

/** The list's button: after a dialog that says how it goes a terminal window opens, where the user signs in to one more account of the chat's agent. It never rejects. */
export async function addAccount(app: App): Promise<void> {
  const thread = app.session.info?.session_id
  const login = thread === undefined ? undefined : app.link.loginOf(thread)
  app.models.close()
  if (login === undefined) return
  try {
    if (await app.native.addAccount?.(providerOf(login))) app.tells.tell("Go on in the terminal window that opened. After that, /account lists the new account", "info")
  } catch (error) {
    app.tells.tell(`Could not add an account: ${(error as Error).message}`, "warn")
  }
}

/** How often one choice may be asked about: the server's list of what to agree to can only grow while it is read. */
const ASKED_AT_MOST = 3

/**
 * Moves `thread` to the account `to`. What the server wants the user's word
 * for goes back to it as agreed: the core has the user say yes to it first.
 */
export async function moveTo(app: App, thread: string, to: string): Promise<void> {
  const { link } = app
  const stays = link.loginOf(thread) === to
  let accepted: readonly string[] = []
  for (let n = 0; n < ASKED_AT_MOST; n++) {
    const { moved, needsOk, pending } = await link.useAccount(thread, to, accepted)
    if (needsOk.length === 0) {
      // A move that is done the server notes in the chat itself.
      const name = link.accounts?.find((a) => a.id === to)?.name ?? link.catalog.accountLabel(to) ?? UNKNOWN_ACCOUNT
      if (pending) app.tells.tell(`This chat moves to ${name} when its turn ends`, "info")
      else if (!moved && stays) app.tells.tell(`This chat goes on with ${name}`, "info")
      return
    }
    accepted = needsOk
  }
  throw new Error("what there is to agree to keeps changing: try again")
}
