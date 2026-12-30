// Fakes for the TUI's SDK tests: service ports that record calls, log
// decoders (thread.text as plain text; test.event as one JSON v8 Event, so
// a test can put any event in a thread's log), and an App over SdkServer
// over FakeGateway.

import { Address, H7Client, newSeed, signerFromSeed } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import { mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import { nodeFile } from "../src/connection/sdk/identity"
import { tuiAddressOf } from "../src/connection/sdk/ports"
import type { Account, AccountMove, LimitsEvent, SwappedEvent } from "../src/connection/port"
import { SdkServer } from "../src/connection/sdk/server"
import type { Decoders, Delta, Ports } from "../src/connection/sdk/types"
import type { Event } from "../src/model"
import { App, type AppOptions } from "../src/state/app"

export const NODE = Address.parse("h7://you/laptop")
export const T1 = "h7://you/laptop/thread/1"

/**
 * A home as a 0.6 server leaves it at start: node.toml naming NODE, and
 * identity/known.toml listing `key` as the node's key.
 */
export function writeHome06(home: string, key: Uint8Array = new Uint8Array(32).fill(7)): void {
  writeFileSync(nodeFile(home), 'owner = "you"\nnode = "laptop"\n')
  mkdirSync(join(home, "identity"), { recursive: true })
  const hex = Array.from(key, (b) => b.toString(16).padStart(2, "0")).join("")
  writeFileSync(join(home, "identity", "known.toml"), `[[key]]\npetname = "laptop"\nkind = "node"\npublic = "${hex}"\n`)
}

export const decoders: Decoders = {
  decode: (e) => {
    if (e.kind === "thread.text") return [{ kind: "text", text: new TextDecoder().decode(e.payload) } as Event]
    if (e.kind === "test.event") return [JSON.parse(new TextDecoder().decode(e.payload)) as Event]
    return []
  },
}

/** Puts one v8 Event in a thread's log, as the thread actor would log it. */
export function say(gw: FakeGateway, event: Event | LimitsEvent | SwappedEvent, thread = T1): void {
  gw.append(thread, "test.event", new TextEncoder().encode(JSON.stringify(event)))
}

/** A backend config.toml has not turned on, as backends.list says it. */
export const OFF_BACKEND = { id: "codex", name: "Codex", enabled: false, experimental: true, why: "experimental: set enabled = true under [backends.codex] in config.toml" }

/** An account as the server lists it: signed in, on a plan, unless `also` says otherwise. */
export function account(id: string, name: string, also: Partial<Account> = {}): Account {
  return { id, backend: id.split(".")[0]!, name, state: "login_saved", billing: "plan", isDefault: false, removed: false, ...also }
}

/**
 * The server's accounts: `list` is what it lists (an error: what it
 * refuses with), `changed()` its event, and `move` answers
 * `thread.use_account` (by default the move is done).
 */
export interface FakeAccounts {
  list: Account[] | Error
  changed: () => void
  move: (req: { thread: string; account: string; accepted: readonly string[] }) => AccountMove | Promise<AccountMove>
}

/** `limits`: what each login last reported; `limitsChanged()` says that one reported again. */
export function fakePorts(calls: string[]): Ports & { delta: (d: Delta) => void; limits: Map<string, LimitsEvent>; limitsChanged: () => void; book: FakeAccounts } {
  let accountsFn: (() => void) | undefined
  const book: FakeAccounts = { list: [], changed: () => accountsFn?.(), move: () => ({ moved: true, needsOk: [] }) }
  const limits = new Map<string, LimitsEvent>()
  let limitsFn: (() => void) | undefined
  let deltaFn: ((d: Delta) => void) | undefined
  const none = async () => {}
  return {
    listChats: async () => [],
    backends: async () => [{ id: "claude", name: "Claude Code" }, OFF_BACKEND],
    open: async (req) => {
      calls.push(`open ${req.cwd}${req.backend ? ` ${req.backend}` : ""}${req.title ? ` ${req.title}` : ""}`)
      return { thread: req.thread ?? T1 }
    },
    detach: async (t) => void calls.push(`detach ${t}`),
    close: none,
    send: async (req) => {
      calls.push(`send ${req.text}`)
      return {}
    },
    chipRemove: none,
    approve: async (req) => void calls.push(`approve ${req.requestId} ${req.decision}`),
    seen: none,
    answer: none,
    interrupt: async () => void calls.push("interrupt"),
    queue: async () => ({}),
    control: async (thread, what, value) => void calls.push(`${what} ${thread} ${value}`),
    swapBackend: async (thread, backend) => {
      calls.push(`swap ${thread} ${backend}`)
      return true
    },
    select: async (req) => void calls.push(`select ${req.thread} ${JSON.stringify(req)}`),
    set: async (id, value) => void calls.push(`set ${id} ${value}`),
    setSecret: async (plugin, key) => void calls.push(`secret ${plugin} ${key}`),
    rename: async (t, title) => void calls.push(`rename ${t} ${title}`),
    pin: async (t, pinned) => void calls.push(`pin ${t} ${pinned}`),
    fork: async (t, title) => (calls.push(`fork ${t}${title ? ` ${title}` : ""}`), "h7://you/laptop/thread/2"),
    clearNotice: async (address) => (calls.push(`clear ${address}`), address.includes("/svc/notices/")),
    runCommand: async () => ({ handled: true }),
    pluginLog: async (name) => [`info ${name} started`],
    stop: async () => void calls.push("stop"),
    updateReady: async (version) => void calls.push(`update_ready ${version}`),
    viewEvent: async () => ({}),
    onDelta: (fn) => {
      deltaFn = fn
      return () => (deltaFn = undefined)
    },
    delta: (d) => deltaFn?.(d),
    planLimits: async (backend) => limits.get(backend),
    onPlanLimits: (fn) => {
      limitsFn = fn
      return () => (limitsFn = undefined)
    },
    accounts: async () => {
      if (book.list instanceof Error) throw book.list
      return [...book.list]
    },
    checkAccounts: async (backend) => void calls.push(`check ${backend}`),
    onAccounts: (fn) => {
      accountsFn = fn
      return () => (accountsFn = undefined)
    },
    useAccount: async (req) => {
      calls.push(`use ${req.account} ${JSON.stringify(req.accepted)}`)
      return book.move(req)
    },
    book,
    limits,
    limitsChanged: () => limitsFn?.(),
  }
}

/** An H7Client on a FakeGateway, redialing fast. */
export async function fakeClient(gw: FakeGateway): Promise<H7Client> {
  return H7Client.connect({
    endpoint: "mem:",
    client: NODE.child("client", "tui-1"),
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    wire: { redialInitialMs: 5, redialMaxMs: 20 },
    // As connect() does: a call named by a whole address (a plugin's) goes there.
    addressOf: tuiAddressOf(NODE),
  })
}

/** A FakeGateway, an SdkServer and an App with a chat open, on a clock that stands still. */
export async function sdkWorld(extra: Pick<AppOptions, "accentStore"> = {}) {
  const gw = await FakeGateway.create(NODE)
  const client = await fakeClient(gw)
  const calls: string[] = []
  const ports = fakePorts(calls)
  const server = new SdkServer(client, ports, decoders)
  let now = 1_000_000
  const app = new App(server, { cwd: "/work", version: "0.6.0", now: () => now, clipboard: async () => undefined, clipboardText: async () => undefined, ...extra })
  await app.open()
  return { gw, client, server, ports, calls, app, advance: (ms: number) => void (now += ms), close: () => server.close() }
}
