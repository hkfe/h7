// Fakes for the tests of the link's adapter (as the TUI's,
// clients/tui/test/sdk_fakes.ts): service ports that record calls, log
// decoders (thread.text as plain text; test.event as one JSON v8 Event, so
// a test can put any event in a thread's log), and an H7Client over
// FakeGateway. A thread made with a folder has it in its log's first entry,
// thread.created, as the server writes it, and the fake ports read it there.

import { create, toBinary } from "@bufbuild/protobuf"
import { Address, type DialFn, H7Client, newSeed, signerFromSeed } from "@h7/client"
import { CreatedEventSchema } from "@h7/client/pb/h7/svc/thread_pb"
import { PromptClosedEventSchema, PromptOpenEventSchema, ThreadState } from "@h7/client/pb/h7/svc/tree_pb"
import { FakeGateway } from "@h7/client/testing"

import type { Native } from "../src/connection/native"
import { threadOf } from "../src/connection/sdk/model"
import { appAddressOf } from "../src/connection/sdk/ports"
import { SdkServer } from "../src/connection/sdk/server"
import type { Decoders, Delta, Ports } from "../src/connection/sdk/types"
import type { Event } from "../src/model"
import { App } from "../src/state/app"

/** What the page asks of the system, answered as by a user who picks no folder. */
export const noNative: Native = {
  openLink: async () => {},
  pickFolder: async () => null,
  listFiles: async () => ({ files: [], more: false }),
  loadDrafts: async () => [],
  keepDraft: async () => {},
}

export const NODE = Address.parse("h7://you/laptop")
export const T1 = "h7://you/laptop/thread/1"

export const decoders: Decoders = {
  decode: (e) => {
    if (e.kind === "thread.text") return [{ kind: "text", text: new TextDecoder().decode(e.payload) } as Event]
    if (e.kind === "test.event") return [JSON.parse(new TextDecoder().decode(e.payload)) as Event]
    return []
  },
}

/**
 * Puts one v8 Event in a thread's or a subagent's log, as the thread actor
 * would log it: an approval with the prompt it opens in the thread's, for a
 * person has to answer (`request` puts one that waits for none).
 */
export function say(gw: FakeGateway, event: Event, address = T1): void {
  request(gw, event, address)
  if (event.kind === "approval_needed") prompts(gw, event.request_id, threadOf(address))
  else if (event.kind === "approval_resolved" || event.kind === "approval_cancelled") promptClosed(gw, event.request_id, threadOf(address))
}

/** Puts one v8 Event in a log and nothing else. */
export function request(gw: FakeGateway, event: Event, thread = T1): void {
  gw.append(thread, "test.event", new TextEncoder().encode(JSON.stringify(event)))
}

/** The thread opens a prompt: a person has to answer what it, or a subagent of it, asked. */
export function prompts(gw: FakeGateway, id: string, thread = T1): void {
  gw.append(thread, "tree.prompt_open", toBinary(PromptOpenEventSchema, create(PromptOpenEventSchema, { id, question: "Bash: ls", choices: ["allow", "deny"] })))
}

/** Its prompt was answered. */
export function promptClosed(gw: FakeGateway, id: string, thread = T1): void {
  gw.append(thread, "tree.prompt_closed", toBinary(PromptClosedEventSchema, create(PromptClosedEventSchema, { id, outcome: "answered" })))
}

/** The folders in the thread.created entries written to each FakeGateway's logs, by thread. */
const created = new WeakMap<FakeGateway, Map<string, string>>()

/** Writes `thread`'s first log entry, thread.created, with its folder. */
export function createdIn(gw: FakeGateway, thread: string, cwd: string, title = ""): void {
  gw.append(thread, "thread.created", toBinary(CreatedEventSchema, create(CreatedEventSchema, { title, cwd })))
  const folders = created.get(gw) ?? new Map<string, string>()
  created.set(gw, folders)
  folders.set(thread, cwd)
}

/** What a Thread node says of `status`, as the server writes it: the word, and what is read of it. */
export const statusProps = (status: string) => ({ status, state: STATES[status] ?? ThreadState.IDLE, busy: status === "running" || status === "waiting", needs_you: status === "waiting" })
const STATES: Record<string, ThreadState> = { running: ThreadState.RUNNING, waiting: ThreadState.WAITING }

/** `thread`'s status changes. */
export function setStatus(gw: FakeGateway, thread: string, status: string): void {
  for (const [prop, value] of Object.entries(statusProps(status))) gw.set(thread, "Thread", prop, value, thread)
}

/** Ports that record what they are asked in `calls`; with `gw`, a thread's folder is its thread.created entry's there. */
export function fakePorts(calls: string[], gw?: FakeGateway): Ports & { delta: (d: Delta) => void } {
  let deltaFn: ((d: Delta) => void) | undefined
  const none = async () => {}
  return {
    listChats: async () => [],
    ...(gw ? { folder: async (thread: string) => created.get(gw)?.get(thread) } : {}),
    open: async (req) => {
      calls.push(`open ${req.cwd}`)
      return { thread: req.thread ?? T1 }
    },
    detach: async (t) => void calls.push(`detach ${t}`),
    close: async (t) => void calls.push(`close ${t}`),
    rename: async (t, title) => void calls.push(`rename ${t} ${title}`),
    pin: async (t, pinned) => void calls.push(`pin ${t} ${pinned}`),
    fork: async (t, title) => {
      calls.push(`fork ${t} ${title ?? ""}`)
      return `${t}-fork`
    },
    send: async (req) => {
      calls.push(`send ${req.text}`)
      return {}
    },
    chipRemove: async (t, id) => void calls.push(`chip ${t} ${id}`),
    clearNotice: async (address) => {
      calls.push(`clear ${address}`)
      return true
    },
    approve: async (req) => void calls.push(`approve ${req.requestId} ${req.decision}`),
    seen: none,
    answer: none,
    interrupt: async () => void calls.push("interrupt"),
    queue: async () => ({}),
    swapBackend: async (thread, backend) => void calls.push(`swap ${thread} ${backend}`),
    accounts: async () => [],
    checkAccounts: async (backend) => void calls.push(`check ${backend}`),
    onAccounts: () => () => {},
    planLimits: async () => new Map(),
    onPlanLimits: () => () => {},
    useAccount: async (req) => {
      calls.push(`account ${req.thread} ${req.account} ${JSON.stringify(req.accepted)}`)
      return { moved: true, needsOk: [] }
    },
    select: async (req) => void calls.push(`select ${req.thread} ${JSON.stringify(req)}`),
    set: async (id, value) => void calls.push(`set ${id} ${value}`),
    setSecret: async (plugin, key, value) => void calls.push(`secret ${plugin} ${key} ${value}`),
    runCommand: async () => ({ handled: true }),
    stop: async () => void calls.push("stop"),
    onDelta: (fn) => {
      deltaFn = fn
      return () => (deltaFn = undefined)
    },
    delta: (d) => deltaFn?.(d),
  }
}

/** An H7Client on a FakeGateway, redialing fast; another window is another `name`. */
export async function fakeClient(gw: FakeGateway, name = "desktop", more: { dial?: DialFn; maxRedials?: number } = {}): Promise<H7Client> {
  return H7Client.connect({
    endpoint: "mem:",
    client: NODE.child("client", name),
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    // As the app's own connection (src/connection/wire.ts).
    addressOf: appAddressOf(NODE),
    wire: { redialInitialMs: 5, redialMaxMs: 20 },
    ...more,
  })
}

/**
 * A window: an App over the page's link over a FakeGateway whose threads
 * are `titles` (thread/1, thread/2, ...), all listed.
 */
export async function sdkApp(...titles: FakeThread[]) {
  const { gw, threads } = await sdkGateway(titles)
  const calls: string[] = []
  const server = new SdkServer(await fakeClient(gw), fakePorts(calls, gw), decoders)
  const app = new App(server, noNative)
  await app.enter()
  return { gw, app, server, calls, threads, close: () => server.close() }
}

/** A thread of a FakeGateway: its title, or its Thread node's props. */
export type FakeThread = string | { title: string; status?: string; updated_ms?: number; cwd?: string; events?: readonly Event[] }

/** A FakeGateway whose threads are `threads`: thread/1, thread/2, ... */
export async function sdkGateway(threads: readonly FakeThread[]): Promise<{ gw: FakeGateway; threads: string[] }> {
  const gw = await FakeGateway.create(NODE)
  const addresses = threads.map((one, i) => {
    const thread = `${NODE}/thread/${i + 1}`
    const { cwd, events, ...props } = typeof one === "string" ? { title: one } : one
    if (cwd !== undefined) createdIn(gw, thread, cwd, props.title)
    for (const event of events ?? []) say(gw, event, thread)
    for (const [prop, value] of Object.entries(props)) gw.set(thread, "Thread", prop, value, thread)
    if (typeof one !== "string" && one.status !== undefined) setStatus(gw, thread, one.status)
    return thread
  })
  return { gw, threads: addresses }
}
