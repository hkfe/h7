// Accounts in the window: the name in the status line, the picker that
// `/account` opens and the question before a conversation moves. The server
// is a fake: it lists the accounts and answers `thread.use_account`.

import { afterEach, describe, expect, test } from "bun:test"

import { H7Error } from "@h7/client"

import { type Account, ServerError } from "../src/connection/port"
import { AccountAsk, AccountPicker, askWords, choices, oneLogin, rowSays, shownAccount } from "../src/state/accounts"
import { GUARD_MS } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { frame, frameText, screen } from "../src/ui/screen"
import { plain, span, timeAhead, width } from "../src/view/text"
import { hasText, press, type, waitFor } from "./helpers"
import { handled, account, say, sdkWorld, T1 } from "./sdk_fakes"

const WORK = "claude.k7fm2q9x"
const LAB = "claude.b4n5m6k7"
const MAIN = account("claude", "Main")
const ACCOUNTS = [MAIN, account(WORK, "Work"), account(LAB, "Lab")]
const T2 = "h7://you/laptop/thread/2"

let w: Awaited<ReturnType<typeof sdkWorld>> | undefined
afterEach(() => {
  w?.close()
  w = undefined
})

/** A window on a thread of `login`, with `accounts` listed. */
async function on(login: string, accounts: Account[] | Error = ACCOUNTS) {
  const base = (w = await sdkWorld())
  const world = Object.assign(base, { book: base.ports.book })
  world.gw.set(T1, "Thread", "backend", login)
  world.book.list = accounts
  world.book.changed()
  await waitFor(() => world.app.login() === login && (accounts instanceof Error || world.app.server.accounts?.length === accounts.length), "the accounts")
  return world
}

type World = Awaited<ReturnType<typeof on>>

const status = (world: World, columns = 100) => plain(statusLine(world.app, columns)).trim()
const uses = (world: World) => world.calls.filter((c) => c.startsWith("use "))
const picker = (world: World) => (world.app.picker?.kind === "accounts" ? world.app.picker.accounts : undefined)
const ask = (world: World) => (world.app.picker?.kind === "account_ask" ? world.app.picker.ask : undefined)
const notices = (world: World) => world.app.transcript.items.flatMap((i) => (i.kind === "notice" ? [i.text] : []))
const words = (world: World) => frameText(screen(world.app, 100, 30)).join("\n")

async function open(world: World) {
  type(world.app, "/account")
  press(world.app, "enter")
  await waitFor(() => picker(world) !== undefined, "the picker")
}

/** Asks for the account `name` in the open picker. */
function choose(world: World, name: string) {
  const at = picker(world)!.rows.findIndex((a) => a.name === name)
  press(world.app, "home")
  for (let i = 0; i < at; i++) press(world.app, "down")
  press(world.app, "enter")
}

describe("the status line", () => {
  test("names the account beside its limits, and only when the provider has more than one", async () => {
    const world = await on("claude", [MAIN, account("codex", "Main"), account("codex.k7fm2q9x", "Work")])
    say(world.gw, { kind: "limits", session: 0.42, weekly: 0.18, limited: false })
    await waitFor(() => world.app.usageLimits?.session === 0.42, "the limits")
    expect(status(world)).toBe("5h 42% · week 18%")
    world.book.list = ACCOUNTS
    world.book.changed()
    await waitFor(() => status(world) === "Main · 5h 42% · week 18%", "the name")
  })

  test("follows a move at once, and drops the limits of the account it left", async () => {
    const world = await on("claude")
    say(world.gw, { kind: "limits", session: 0.42, limited: false })
    await waitFor(() => status(world) === "Main · 5h 42%", "Main")
    say(world.gw, { kind: "swapped", from: "claude", backend: WORK })
    await waitFor(() => status(world) === "Work", "Work, with no limits")
  })

  test("shows a new name, and that the account was removed", async () => {
    const world = await on(WORK)
    expect(status(world)).toBe("Work")
    world.book.list = [MAIN, account(WORK, "Office")]
    world.book.changed()
    await waitFor(() => status(world) === "Office", "the new name")
    world.book.list = [MAIN, account(WORK, "Office", { removed: true })]
    world.book.changed()
    await waitFor(() => status(world) === "Office (removed)", "removed")
  })

  test("keeps the name when room is short, after all else went", async () => {
    const world = await on(WORK, [MAIN, account(WORK, "Upkeep of all older client sites")])
    say(world.gw, { kind: "limits", session: 0.42, weekly: 0.18, limited: false })
    await waitFor(() => world.app.usageLimits !== undefined, "the limits")
    world.app.segments.set("~h7.health", { spans: [span("something is wrong")] } as never)
    for (let columns = 100; columns >= 12; columns--) {
      const line = statusLine(world.app, columns)
      expect(width(plain(line))).toBeLessThanOrEqual(columns)
      expect(plain(line)).toContain("Upkee")
    }
  })

  test("never shows an id, also when the accounts cannot be read", async () => {
    const world = await on(WORK, new Error("damaged"))
    await waitFor(() => status(world) === "unknown account", "no name")
    expect(words(world)).not.toContain("k7fm2q9x")
  })

  test("keeps the last names when the accounts can no longer be read", async () => {
    const world = await on(WORK)
    world.book.list = new Error("damaged")
    world.book.changed()
    await Bun.sleep(0)
    expect(status(world)).toBe("Work")
  })
})

describe("the picker", () => {
  test("/account opens it on the thread's account, and has the server check that provider's logins", async () => {
    const world = await on(WORK)
    await open(world)
    expect(picker(world)!.rows.map((a) => a.name)).toEqual(["Main", "Work", "Lab"])
    expect(picker(world)!.selected).toBe(1)
    await waitFor(() => world.calls.includes("check claude"), "the check")
    expect(uses(world)).toEqual([])
  })

  test("names the provider also while its program did not answer the catalog yet", async () => {
    const world = await on("claude", [account("claude", "Main", { provider: "Claude Code" }), account(WORK, "Work")])
    await open(world)
    expect(words(world)).toContain("Claude Code accounts")
  })

  test("a move sends one use_account and closes; the server notes it in the thread", async () => {
    const world = await on("claude")
    await open(world)
    const before = notices(world).length
    choose(world, "Work")
    await waitFor(() => world.app.picker === undefined, "the picker to close")
    expect(uses(world)).toEqual([`use ${WORK} []`])
    expect(notices(world).length).toBe(before)
  })

  test("the account the thread is on answers already on it", async () => {
    const world = await on(WORK)
    world.book.move = () => ({ moved: false, needsOk: [] })
    await open(world)
    press(world.app, "enter")
    await waitFor(() => world.app.toastText() === "already on Work", "the toast")
  })

  test("a refusal shows why, without the code, and the picker stays for another choice", async () => {
    const world = await on("claude")
    world.book.move = () => Promise.reject(new ServerError("internal", "A turn is running; wait for it, or stop it.", false, undefined, { code: "h7/thread_cannot_swap" }))
    await open(world)
    choose(world, "Work")
    await waitFor(() => picker(world)?.refusal !== undefined, "the refusal")
    expect(words(world)).toContain("A turn is running; wait for it, or stop it.")
    expect(words(world)).not.toContain("h7/")
    press(world.app, "down")
    expect(picker(world)!.refusal).toBeUndefined()
  })

  test("takes no text and no second choice while the server answers, so nothing goes to the wrong account", async () => {
    const world = await on("claude")
    let answer!: (r: { moved: boolean; needsOk: string[] }) => void
    world.book.move = () => new Promise((resolve) => (answer = resolve))
    await open(world)
    choose(world, "Work")
    type(world.app, "hello")
    press(world.app, "enter")
    await waitFor(() => uses(world).length === 1, "the call")
    expect(world.app.draft()).toBe("")
    expect(world.calls.some((c) => c.startsWith("send"))).toBe(false)
    answer({ moved: true, needsOk: [] })
    await waitFor(() => world.app.picker === undefined, "the picker to close")
    expect(uses(world)).toHaveLength(1)
  })

  test("closed before the server answered: a refusal is a notice, and a question is no yes", async () => {
    const world = await on("claude")
    const answers: { resolve: (r: { moved: boolean; needsOk: string[] }) => void; reject: (e: Error) => void }[] = []
    world.book.move = () => new Promise((resolve, reject) => answers.push({ resolve, reject }))
    await open(world)
    choose(world, "Work")
    await waitFor(() => answers.length === 1, "the call")
    press(world.app, "escape")
    answers[0]!.reject(new ServerError("internal", "Work is signed out."))
    await waitFor(() => hasText(world.app, "Work is signed out."), "the notice")
    await open(world)
    choose(world, "Work")
    await waitFor(() => answers.length === 2, "the second call")
    press(world.app, "escape")
    answers[1]!.resolve({ moved: false, needsOk: ["claude"] })
    await Bun.sleep(0)
    expect(world.app.picker).toBeUndefined()
    expect(uses(world)).toHaveLength(2)
  })

  test("takes the list again while open: the highlight and the filter stay", async () => {
    const world = await on("claude")
    await open(world)
    type(world.app, "b")
    expect(picker(world)!.rows.map((a) => a.name)).toEqual(["Lab"])
    world.book.list = [MAIN, account("claude.zzzzzzzz", "Bank"), account(LAB, "Lab", { state: "signed_out" })]
    world.book.changed()
    await waitFor(() => picker(world)!.rows.length === 2, "the new list")
    expect(picker(world)!.rows[picker(world)!.selected]!.name).toBe("Lab")
    expect(picker(world)!.filter).toBe("b")
  })

  test("the highlighted account is removed meanwhile: Enter takes no other one", async () => {
    const world = await on("claude")
    await open(world)
    press(world.app, "down")
    expect(picker(world)!.rows[picker(world)!.selected]!.name).toBe("Work")
    world.book.list = [MAIN, account(WORK, "Work", { removed: true }), account(LAB, "Lab")]
    world.book.changed()
    await waitFor(() => picker(world)!.rows.length === 2, "the new list")
    expect(words(world)).not.toContain("❯ 1")
    expect(words(world)).not.toContain("❯ 2")
    press(world.app, "enter")
    // The list comes again, also with the account in it: only a new choice counts.
    world.book.list = ACCOUNTS
    world.book.changed()
    await waitFor(() => picker(world)!.rows.length === 3, "the next list")
    press(world.app, "enter")
    expect(uses(world)).toEqual([])
    press(world.app, "down")
    expect(picker(world)!.selected).toBe(0)
    choose(world, "Lab")
    await waitFor(() => uses(world).length === 1, "the move")
    expect(uses(world)).toEqual([`use ${LAB} []`])
  })

  test("a move in another window marks the new account here", async () => {
    const world = await on("claude")
    await open(world)
    say(world.gw, { kind: "swapped", from: "claude", backend: LAB })
    await waitFor(() => picker(world)!.login === LAB, "the move")
  })

  test("closes with the chat it was opened for", async () => {
    const world = await on("claude")
    await open(world)
    await world.app.openSession(T2)
    await waitFor(() => world.app.session?.session_id === T2, "the other chat")
    expect(world.app.picker).toBeUndefined()
  })

  test("one login says how to add another, and one that cannot have more says so", async () => {
    const world = await on("claude", [MAIN])
    type(world.app, "/account")
    press(world.app, "enter")
    await waitFor(() => hasText(world.app, "one login here"), "the words")
    expect(notices(world).at(-1)).toBe("claude has one login here. Add another on the computer H7 runs on: h7 account add claude <name>")
    expect(oneLogin([], "pi", (p) => p)).toBe("This agent has one login here. H7 cannot add another.")
  })

  test("a thread on a removed account can still leave it", async () => {
    const world = await on(WORK, [MAIN, account(WORK, "Work", { removed: true }), account(LAB, "Old", { removed: true })])
    await open(world)
    expect(picker(world)!.rows.map((a) => a.name)).toEqual(["Main", "Work"])
    choose(world, "Main")
    await waitFor(() => uses(world).length === 1, "the move")
    expect(uses(world)).toEqual(["use claude []"])
  })

  test("accounts that cannot be read say why", async () => {
    const world = await on("claude")
    world.book.list = new ServerError("internal", "H7 cannot read accounts.toml: line 12.")
    type(world.app, "/account")
    press(world.app, "enter")
    await waitFor(() => hasText(world.app, "H7 cannot read accounts.toml: line 12."), "the reason")
    expect(world.app.picker).toBeUndefined()
  })

  test("/account with a name is the server's command", async () => {
    const world = await on("claude")
    const ran: string[] = []
    world.ports.runCommand = async (req) => {
      ran.push(req.line ?? "")
      return handled()
    }
    type(world.app, "/account work")
    press(world.app, "enter")
    await waitFor(() => ran.length === 1, "the command")
    expect(ran).toEqual(["/account work"])
    expect(world.app.picker).toBeUndefined()
  })

  test("a line the server refuses comes back, with the server's words and no word of a message", async () => {
    const world = await on("claude")
    const said = "There is no Claude Code account called \"wrok\". You have: main, Work."
    world.ports.runCommand = () => Promise.reject(new H7Error("h7/account_unknown", said, { next: "/account shows them" }))
    type(world.app, "/account wrok")
    press(world.app, "enter")
    await waitFor(() => notices(world).length > 0, "the refusal")
    expect(notices(world)).toEqual([`/account: ${said} [h7/account_unknown]\n/account shows them`])
    expect(world.app.composer.text()).toBe("/account wrok")
  })
})

describe("the picker's keys", () => {
  const many = [MAIN, ...Array.from({ length: 59 }, (_, i) => account(`claude.${String(i).padStart(8, "a")}`, `Customer ${i + 1}`))]
  const keys = (p: AccountPicker, ...names: Parameters<AccountPicker["key"]>[0]["name"][]) => names.map((name) => p.key({ name }))
  const char = (p: AccountPicker, text: string) => [...text].map((c) => p.key({ name: "char", char: c }))

  test("all of sixty accounts can be reached and chosen", () => {
    const p = new AccountPicker(T1, many, "claude")
    for (const [i, a] of many.entries()) {
      expect(p.selected).toBe(i)
      expect(p.key({ name: "enter" })).toEqual({ kind: "pick", id: a.id })
      p.key({ name: "down" })
    }
    expect(p.selected).toBe(59)
    keys(p, "home", "pagedown", "pagedown", "pageup")
    expect(p.selected).toBe(8)
    keys(p, "end")
    expect(p.selected).toBe(59)
  })

  test("a number chooses one of the first nine, and is part of the name once something is typed", () => {
    const p = new AccountPicker(T1, many, "claude")
    char(p, "9")
    expect([p.selected, p.filter]).toEqual([8, ""])
    char(p, "CUSTOMER 5")
    expect(p.rows.map((a) => a.name)).toEqual(["Customer 5", ...Array.from({ length: 10 }, (_, i) => `Customer ${50 + i}`)])
    char(p, "x")
    expect(p.key({ name: "enter" })).toEqual({ kind: "none" })
  })

  test("the filter does not match ids, which nobody sees", () => {
    const p = new AccountPicker(T1, ACCOUNTS, "claude")
    char(p, "k7fm")
    expect(p.rows).toEqual([])
  })

  test("a row says what choosing it does, or why it cannot be", () => {
    const says = (also: Partial<Account>, id = WORK) => rowSays(account(id, "Work", also), "claude")
    expect(says({})).toBe("moves this thread here")
    expect(says({ isDefault: true, billing: "per_token" })).toBe("moves this thread here · new threads start on it · billed per token")
    expect(says({ state: "signed_out" })).toBe("signed out")
    expect(says({ state: "not_ready" })).toBe("login not finished")
    expect(says({ state: "missing" })).toBe("folder missing")
    // Unknown is no reason, and Main may be paid in ways H7 does not see.
    expect(says({ state: "unknown" })).toBe("moves this thread here")
    expect(rowSays(account("claude", "Main", { state: "signed_out" }), WORK)).toBe("moves this thread here · signed out")
    expect(rowSays(MAIN, "claude")).toBe("this thread is on it")
  })

  test("an account under the highlight that is removed, or that the filter no longer leaves, is replaced by none", () => {
    const spare = account("claude.c3c3c3c3", "Spare")
    for (const work of [account(WORK, "Work", { removed: true }), account(WORK, "Office")]) {
      const p = new AccountPicker(T1, [...ACCOUNTS, account("claude.d4d4d4d4", "Worker")], "claude")
      char(p, "wor")
      expect(p.rows[p.selected]!.name).toBe("Work")
      p.adopt([MAIN, work, account(LAB, "Lab"), spare, account("claude.d4d4d4d4", "Worker")], "claude")
      expect(p.rows.map((a) => a.name)).toEqual(["Worker"])
      expect(p.key({ name: "enter" })).toEqual({ kind: "none" })
    }
  })

  test("a row that comes while the filter left none is not chosen by itself", () => {
    const p = new AccountPicker(T1, ACCOUNTS, "claude")
    char(p, "spare")
    p.adopt([...ACCOUNTS, account("claude.c3c3c3c3", "Spare")], "claude")
    expect(p.rows).toHaveLength(1)
    expect(p.key({ name: "enter" })).toEqual({ kind: "none" })
    keys(p, "down")
    expect(p.key({ name: "enter" })).toEqual({ kind: "pick", id: "claude.c3c3c3c3" })
  })

  test("only the thread's provider is listed", () => {
    expect(choices([...ACCOUNTS, account("codex", "Main"), account("codex.k7fm2q9x", "Work")], "codex").map((a) => a.id)).toEqual(["codex", "codex.k7fm2q9x"])
  })
})

describe("the question", () => {
  const asked = async (needsOk = ["claude"]) => {
    const world = await on("claude")
    world.book.move = (req) => (req.accepted.length >= needsOk.length ? { moved: true, needsOk: [] } : { moved: false, needsOk })
    await open(world)
    choose(world, "Work")
    await waitFor(() => ask(world) !== undefined, "the question")
    return world
  }

  test("asks before the conversation moves, and yes sends the same list back", async () => {
    const world = await asked(["claude", LAB])
    expect(words(world)).toContain("Move this thread to claude (Work)?")
    expect(words(world)).toContain("Main and Lab to Work.")
    world.advance(GUARD_MS)
    press(world.app, "enter")
    await waitFor(() => world.app.picker === undefined, "the move")
    expect(uses(world)).toEqual([`use ${WORK} []`, `use ${WORK} ["claude","${LAB}"]`])
  })

  test("a reflex Enter agrees to nothing, nor does what is typed at it", async () => {
    const world = await asked()
    press(world.app, "enter")
    type(world.app, "yes")
    world.app.paste("yy")
    expect(ask(world)).toBeDefined()
    expect(uses(world)).toHaveLength(1)
  })

  test("stay, n and esc send nothing", async () => {
    for (const no of [["right", "enter"], ["tab", "enter"], ["escape"], [{ name: "char", char: "n" }]] as Parameters<typeof press>[1][][]) {
      const world = await asked()
      world.advance(GUARD_MS)
      for (const k of no) press(world.app, k)
      expect(world.app.picker).toBeUndefined()
      expect(uses(world)).toHaveLength(1)
      world.close()
    }
  })

  test("a list that grew meanwhile is asked again, behind its own guard", async () => {
    const world = await asked()
    world.advance(GUARD_MS)
    const first = ask(world)!
    world.book.move = () => ({ moved: false, needsOk: ["claude", LAB] })
    press(world.app, "enter")
    await waitFor(() => ask(world) !== undefined && ask(world) !== first, "the new question")
    press(world.app, "enter")
    expect(uses(world)).toHaveLength(2)
    expect(ask(world)!.needsOk).toEqual(["claude", LAB])
  })

  test("a refusal after yes shows in it", async () => {
    const world = await asked()
    world.advance(GUARD_MS)
    world.book.move = () => Promise.reject(new ServerError("internal", "The old Claude Code process has not ended yet."))
    press(world.app, "enter")
    await waitFor(() => ask(world)?.refusal !== undefined, "the refusal")
    expect(words(world)).toContain("The old Claude Code process has not ended yet.")
  })

  test("says what is known of the target's limit, and names no other account", async () => {
    const world = await on("claude", [...ACCOUNTS, account("claude.c3c3c3c3", "Spare")])
    world.ports.limits.set(WORK, { kind: "limits", session: 1, limited: true })
    world.book.move = () => ({ moved: false, needsOk: ["claude"] })
    await open(world)
    choose(world, "Work")
    await waitFor(() => ask(world) !== undefined, "the question")
    expect(words(world)).toContain("Work has reached its limit.")
    expect(words(world)).not.toContain("Spare")
  })

  test("a limit that ends on another day says which", () => {
    const now = new Date(2026, 11, 31, 12, 0).getTime()
    const at = (day: number, hour: number) => timeAhead(new Date(2026, 11, day, hour, 5).getTime(), now)
    expect(at(31, 14)).toBe("14:05")
    expect(at(32, 2)).toBe("Fri 02:05")
    expect(at(37, 23)).toBe("Wed 23:05")
    expect(at(38, 14)).toBe("7 Jan 14:05")
  })

  const said = (needsOk: string[], accounts = ACCOUNTS, login = "claude", to = WORK, limits?: ConstructorParameters<typeof AccountAsk>[3]) =>
    askWords(new AccountAsk(T1, to, needsOk, limits), accounts, login, (p) => (p === "claude" ? "Claude Code" : "Codex"), 1000)

  test("an account billed per token says so in place of the limit", () => {
    const { text } = said(["claude"], [MAIN, account(WORK, "Work", { billing: "per_token" })])
    expect(text[0]).toEndWith("Work may keep notes from it for this project. Work is billed per token.")
  })

  test("a key in a settings file is asked about alone when no text moves", () => {
    const key = "This project's .claude/settings.json sets apiKeyHelper. Requests may be paid by that key, not by Work."
    expect(said([key])).toEqual({ title: "Move this thread to Claude Code (Work)?", text: [key], yes: "Move", no: "Stay on Main" })
    expect(said([key], ACCOUNTS, WORK)).toEqual({ title: "Go on with Claude Code (Work)?", text: [key], yes: "Go on", no: "Not now" })
  })

  test("a source of another provider is named with it, and an unknown one without its id", () => {
    const both = [...ACCOUNTS, account("codex", "Main")]
    expect(said(["codex"], both).text[0]).toContain("from Codex to Work.")
    expect(said(["codex"], [...both, account("codex.k7fm2q9x", "Work")]).text[0]).toContain("from Codex (Main) to Work.")
    expect(said(["claude.gonegone"]).text[0]).toContain("from unknown account to Work.")
    expect(said(["codex"], both, "codex").no).toBe("Stay on Codex")
  })

  test("a removed source is told apart from a new account of the same name", () => {
    const { text, no } = said([WORK], [MAIN, account(WORK, "Work", { removed: true }), account(LAB, "Work")], WORK, LAB)
    expect(text[0]).toContain("from Work (removed) to Work.")
    expect(no).toBe("Stay on Work (removed)")
    const codex = [...ACCOUNTS, account("codex", "Main"), account("codex.k7fm2q9x", "Work", { removed: true })]
    expect(said(["codex.k7fm2q9x"], codex).text[0]).toContain("from Codex (Work, removed) to Work.")
  })

  test("a limit whose reset passed is not mentioned", () => {
    expect(said(["claude"], ACCOUNTS, "claude", WORK, { kind: "limits", limited: true, resets_at_ms: 999 }).text).toHaveLength(1)
    expect(said(["claude"], ACCOUNTS, "claude", WORK, { kind: "limits", limited: true, resets_at_ms: 1001 }).text).toHaveLength(2)
  })
})

test("sixty accounts with the longest names, in any window: nothing sticks out and the highlighted one can be read", async () => {
  const wide = "顧客".repeat(8)
  const accounts = [MAIN, ...Array.from({ length: 59 }, (_, i) => account(`claude.${String(i).padStart(8, "a")}`, `${i} ${i % 2 ? "x".repeat(29) : wide}`))]
  const world = await on("claude", accounts)
  await open(world)
  for (const [columns, rows] of [
    [200, 50],
    [80, 24],
    [40, 24],
    [30, 16],
    [24, 14],
  ] as const) {
    press(world.app, "home")
    for (let i = 0; i < accounts.length; i++) {
      const s = screen(world.app, columns, rows)
      const text = frame(s).map(plain)
      expect(text).toHaveLength(rows)
      for (const line of text) expect(width(line)).toBe(columns)
      expect(text.some((l) => l.includes("❯ ") && l.includes(accounts[i]!.name.slice(0, 5)))).toBe(true)
      press(world.app, "down")
    }
  }
})

test("a message the server refuses for its account stays in the input", async () => {
  const world = await on(WORK)
  world.ports.send = () => Promise.reject(new ServerError("not_found", "Work's folder is missing: /accounts/w. Nothing was sent, and no other account was used."))
  type(world.app, "keep these words")
  press(world.app, "enter")
  await waitFor(() => hasText(world.app, "no other account was used"), "the refusal")
  expect(world.app.draft()).toBe("keep these words")
})

test("a limit names no other account and opens nothing", async () => {
  const world = await on(WORK)
  say(world.gw, { kind: "limits", session: 1, limited: true })
  await waitFor(() => world.app.usageLimits?.limited === true, "the limit")
  expect(status(world)).toBe("Work · limited")
  expect(words(world)).not.toMatch(/Main|Lab|\/account/)
  expect(world.app.picker).toBeUndefined()
})

test("shownAccount waits for the first list", () => {
  expect(shownAccount(undefined, WORK)).toBeUndefined()
  expect(shownAccount([], "claude")).toBeUndefined()
  expect(shownAccount([MAIN, account(WORK, "Work", { removed: true })], "claude")).toBeUndefined()
})
