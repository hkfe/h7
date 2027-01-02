// `/account` (state/accounts.ts): the list of a coding agent's accounts, and
// a chat's move to one. Only the user starts a move, and the words the server
// wants agreed go back to it only in a call of their own, which the core asks
// about. An App over the page's link over the SDK's FakeGateway.

import { afterEach, expect, test } from "bun:test"
import { create, toBinary } from "@bufbuild/protobuf"
import { AccountSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { RouteSchema } from "@h7/client/pb/h7/svc/thread_pb"
import { FakeGateway } from "@h7/client/testing"

import type { Native } from "../src/connection/native"
import { SdkServer } from "../src/connection/sdk/server"
import type { Account } from "../src/model"
import { addAccount } from "../src/state/accounts"
import { App } from "../src/state/app"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, NODE, noNative, T1 } from "./sdk_fakes"

const WORK = "claude.k7fm2q9x"
const UNI = "claude.uni0uni0"

const account = (id: string, name: string, more: Partial<Account> = {}): Account => ({ id, backend: id.split(".")[0]!, name, state: "ready", billing: "", isDefault: false, removed: false, ...more })
const THREE = [account("claude", "Main"), account(WORK, "Work", { isDefault: true }), account(UNI, "Uni", { state: "signed_out" }), account("claude.gone0000", "Gone", { removed: true }), account("codex", "Main")]

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

/** A chat on `login`, and the accounts the server lists. */
async function world(login = "claude", accounts: Account[] = THREE, native: Native = noNative, fails?: Error) {
  const gw = await FakeGateway.create(NODE)
  gw.set(T1, "Thread", "title", "one", T1)
  gw.set(T1, "Thread", "backend", login, T1)
  gw.set(`${NODE}/catalog/main/provider/claude`, "Provider", "label", "Claude Code")
  gw.set(`${NODE}/catalog/main/provider/claude`, "Provider", "enabled", true)
  const calls: string[] = []
  const server = { accounts, changed: () => {}, needs: [] as string[][], busy: false, fails: fails as Error | undefined }
  const ports = fakePorts(calls)
  ports.accounts = async () => {
    if (server.fails) throw server.fails
    return server.accounts
  }
  ports.onAccounts = (fn) => {
    server.changed = fn
    return () => {}
  }
  const move = ports.useAccount
  ports.useAccount = async (req) => {
    const said = await move(req)
    const needsOk = server.needs.shift() ?? []
    return needsOk.length > 0 ? { moved: false, needsOk } : server.busy ? { moved: false, needsOk, pending: true } : said
  }
  const link = new SdkServer(await fakeClient(gw), ports, decoders)
  closers.push(() => link.close())
  const app = new App(link, native)
  await app.enter()
  await waitFor(() => app.threads.get(T1) !== undefined, "the thread listed")
  await app.session.open({ session_id: T1, cwd: "/work", title: "one" })
  await waitFor(() => link.catalog.providers().length === 1, "the catalog")
  const type = async (text: string) => {
    app.composer.type(text)
    await app.composer.enter()
  }
  const moves = () => calls.filter((call) => call.startsWith("account "))
  return { gw, app, server, calls, type, moves }
}

test("/account lists this agent's accounts, and moves nothing by itself", async () => {
  const { app, type, moves } = await world()
  await type("/account")
  await waitFor(() => app.models.list !== undefined, "the list")
  const { title, rows, current, at } = app.models.list!
  expect({ title, current, at }).toEqual({ title: "account", current: "claude", at: 0 })
  expect(rows).toEqual([
    { id: "claude", label: "Main", help: "" },
    { id: WORK, label: "Work", help: "takes over this chat from your next message · new chats start on it" },
    { id: UNI, label: "Uni", help: "signed out" },
  ])
  expect(moves()).toEqual([])
})

test("one chosen is one call; what the server wants agreed goes back in a second", async () => {
  const { app, server, type, moves } = await world()
  await type("/account")
  await waitFor(() => app.models.list !== undefined, "the list")
  await app.models.choose(WORK)
  expect(moves()).toEqual([`account ${T1} ${WORK} []`])
  expect(app.models.list).toBeUndefined()
  server.needs = [["claude"]]
  await type("/account wORK")
  await waitFor(() => moves().length === 3, "the second call")
  expect(moves().slice(1)).toEqual([`account ${T1} ${WORK} []`, `account ${T1} ${WORK} ["claude"]`])
})

test("a no in the dialog moves nothing, is told, and is not asked again", async () => {
  const { app, server, type, moves } = await world()
  await type("/account")
  await waitFor(() => app.models.list !== undefined, "the list")
  const { link } = app
  const asked = link.useAccount.bind(link)
  link.useAccount = async (thread, to, accepted) => {
    if (accepted.length > 0) throw new Error("refused by the desktop app: you said no")
    return asked(thread, to, accepted)
  }
  server.needs = [["claude"]]
  await app.models.choose(WORK)
  expect(moves()).toEqual([`account ${T1} ${WORK} []`])
  expect(app.tells.now?.text).toBe("Could not set the account: refused by the desktop app: you said no")
})

test("a chat's account is the one its route names", async () => {
  const { gw, app } = await world()
  const on = (account?: string) => gw.set(T1, "Thread", "route", toBinary(RouteSchema, create(RouteSchema, { backend: "claude", model: "opus", ...(account ? { account } : {}) })), T1)
  on("k7fm2q9x")
  await waitFor(() => app.link.loginOf(T1) === WORK, "Work")
  await waitFor(() => app.threads.get(T1)?.backend?.name === "Claude Code (Work)", "its name in the sidebar")
  on()
  await waitFor(() => app.link.loginOf(T1) === "claude", "Main")
  await waitFor(() => app.threads.get(T1)?.backend === undefined, "no name on Main")
})

test("a chat that works says when it moves, and its own account takes that back", async () => {
  const { app, server, type, moves } = await world()
  server.busy = true
  await type("/account work")
  await waitFor(() => app.tells.now !== undefined, "the word on it")
  expect(app.tells.now?.text).toBe("This chat moves to Work when its turn ends")
  expect(app.models.list).toBeUndefined()
  server.busy = false
  server.needs = []
  await type("/account main")
  await waitFor(() => moves().length === 2, "the second call")
})

test("a list to agree to that keeps growing ends", async () => {
  const { app, server, type, moves } = await world()
  server.needs = [["a"], ["a", "b"], ["a", "b", "c"], ["d"]]
  await type("/account work")
  await waitFor(() => app.tells.now !== undefined, "the word on it")
  expect(moves()).toHaveLength(3)
  expect(app.tells.now?.text).toContain("keeps changing")
})

test("a name nobody has, and the terminal's own words, are told and move nothing", async () => {
  const { app, type, moves } = await world()
  await type("/account wrok")
  await waitFor(() => app.tells.now !== undefined, "the word on it")
  expect(app.tells.now?.text).toBe('Could not choose the account: no Claude Code account is called "wrok": /account lists them')
  await type("/account default work")
  await waitFor(() => app.tells.now?.text.includes("terminal window only") === true, "the other word")
  await type("/account gone")
  await waitFor(() => app.tells.now?.text.includes('"gone"') === true, "a removed one")
  expect(moves()).toEqual([])
  expect(app.models.list).toBeUndefined()
})

test("with one login it says how to add another; a server that cannot list them says so", async () => {
  const { app, server, type } = await world("claude", [account("claude", "Main")])
  await type("/account")
  await waitFor(() => app.tells.now !== undefined, "the word on it")
  expect(app.tells.now?.text).toBe("Claude Code has one login here. Add another in a terminal on the computer H7 runs on: h7 account add claude <name>")
  server.fails = new Error("no such service")
  await type("/account")
  await waitFor(() => app.tells.now?.text === "Could not choose the account: no such service", "the failure")
  expect(app.models.list).toBeUndefined()
})

test("the button opens the login of the chat's agent, moves nothing, and says why it cannot", async () => {
  const asked: string[] = []
  let fails: Error | undefined
  let yes = false
  const addAccountOf = async (provider: string) => {
    asked.push(provider)
    if (fails) throw fails
    return yes
  }
  const { app, server, type, moves } = await world(WORK, [account("claude", "Main"), account(WORK, "Work")], { ...noNative, addAccount: addAccountOf })
  await type("/account")
  await waitFor(() => app.models.list !== undefined, "the list")
  await addAccount(app)
  // The provider's name, never the account's id.
  expect(asked).toEqual(["claude"])
  expect(app.models.list).toBeUndefined()
  // A no in the dialog needs no word on it.
  expect(app.tells.now).toBeUndefined()
  yes = true
  await addAccount(app)
  expect(app.tells.now?.text).toContain("in the terminal window that opened")
  fails = new Error("no terminal window opened")
  await addAccount(app)
  expect(app.tells.now?.text).toBe("Could not add an account: no terminal window opened")
  expect(moves()).toEqual([])
  // One login alone has the list too: it is where the button is.
  server.accounts = [account(WORK, "Work")]
  await type("/account")
  await waitFor(() => app.models.list?.rows.length === 1, "the list of one")
})

test("a chat just started has no account yet: the list waits for it", async () => {
  const { gw, app, type } = await world("")
  await type("/account")
  await Bun.sleep(150)
  expect([app.models.list, app.tells.now]).toEqual([undefined, undefined])
  gw.set(T1, "Thread", "backend", WORK, T1)
  await waitFor(() => app.models.list?.current === WORK, "the list")
})

test("a chat says which account it is on, and follows a new name; an id is never shown", async () => {
  const { app, server } = await world(WORK)
  const name = () => app.threads.get(T1)?.backend?.name
  await waitFor(() => name() === "Claude Code (Work)", "the account's name")
  expect(app.threads.get(T1)?.backend?.account).toBe("Work")
  server.accounts = [account("claude", "Main"), account(WORK, "Office")]
  server.changed()
  await waitFor(() => name() === "Claude Code (Office)", "the new name")
  server.accounts = [account("claude", "Main")]
  server.changed()
  await waitFor(() => name() === "Claude Code (unknown account)", "no id")
})

test("the catalog names an account the server's list does not have", async () => {
  const { gw, app } = await world(WORK, [account("claude", "Main")])
  const name = () => app.threads.get(T1)?.backend?.name
  await waitFor(() => name() === "Claude Code (unknown account)", "not listed")
  gw.set(`${NODE}/catalog/main/provider/claude`, "Provider", "accounts", [toBinary(AccountSchema, create(AccountSchema, { id: "k7fm2q9x", label: "Work" }))])
  await waitFor(() => name() === "Claude Code (Work)", "the catalog's name")
})

test("before the list is read no account is called unknown, and a failed read is tried again", async () => {
  const { app, server } = await world(WORK, THREE, noNative, new Error("not yet"))
  const name = () => app.threads.get(T1)?.backend?.name
  await waitFor(() => name() === "Claude Code", "the agent alone")
  server.fails = undefined
  await waitFor(() => name() === "Claude Code (Work)", "the account's name, read again")
})

test("the open list follows the server's, and a row that went away leaves none selected", async () => {
  const { app, server, type, moves } = await world()
  await type("/account")
  await waitFor(() => app.models.list !== undefined, "the list")
  const key = (key: string) => app.models.key({ key, code: key, ctrlKey: false, metaKey: false, altKey: false, repeat: false, isComposing: false })
  key("ArrowDown")
  expect(app.models.list!.rows[app.models.list!.at]?.id).toBe(WORK)
  server.accounts = THREE.filter(({ id }) => id !== WORK)
  server.changed()
  await waitFor(() => app.models.list?.rows.length === 2, "the shorter list")
  key("Enter")
  expect(moves()).toEqual([])
})

test("a notice of a limit opens no list and names no account", async () => {
  const { gw, app, moves } = await world()
  gw.set(`${NODE}/limits/main/notice/n1`, "Notice", "message", "Claude Code is at its limit")
  await new Promise((resolve) => setTimeout(resolve, 30))
  expect(app.models.list).toBeUndefined()
  expect(moves()).toEqual([])
})
