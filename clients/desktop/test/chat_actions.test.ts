// Rename, pin, fork and close: typed, and from the menu of a
// chat's row in the sidebar.

import { afterEach, expect, test } from "bun:test"
import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { CreatedEventSchema } from "@h7/client/pb/h7/svc/thread_pb"

import { READ_ONLY } from "../src/connection/read_only"
import { logDecoders } from "../src/connection/sdk/decode"
import { saidBefore } from "../src/connection/sdk/forked"
import type { LogRecord, Ports } from "../src/connection/sdk/types"
import type { Event } from "../src/model"
import { actionsOf, actOn, type ChatAction } from "../src/state/chat_actions"
import { Closed } from "../src/state/closed"
import { renames } from "../src/state/rename"
import type { Group } from "../src/state/threads"
import { sessionInfo, waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { say } from "./sdk_fakes"

let end = () => {}
afterEach(() => {
  end()
  end = () => {}
})

const FOLDER = "/work"
/** Labels come from ids then. */
const NO_CATALOG = { providers: () => [], models: () => [] }
const DONE = [{ kind: "user", text: "hi" }] as Event[]

async function world() {
  const thread = (title: string, updated_ms: number) => ({ title, status: "idle", cwd: FOLDER, updated_ms, events: DONE })
  const w = await openSdkWindow(new Clock(), [thread("One", 30), thread("Two", 20), thread("Three", 10)], 1)
  end = w.end
  const { app, gw, ports } = w
  const [one, two, three] = w.threads as [string, string, string]
  ports.listChats = async () => [...w.threads].map((id, i) => ({ id, title: "", cwd: FOLDER, updated_at: 3 - i, pinned: false }))
  ports.rename = async (id, title) => (w.calls.push(`rename ${id} ${title}`), gw.set(id, "Thread", "title", title, id))
  ports.pin = async (id, pinned) => (w.calls.push(`pin ${id} ${pinned}`), gw.set(id, "Thread", "pinned", pinned, id))
  await app.threads.loadChats()
  await waitFor(() => app.threads.sessions.every((info) => info.cwd === FOLDER), "the folders")
  const keys = (groups: readonly Group[]) => groups.flatMap((group) => group.rows.map((row) => row.key))
  const row = (id: string) => [...app.threads.groups(), app.threads.side("all").archived].flatMap((g) => g.rows).find((one) => one.key === id || one.target.chat_id === id)!
  const actions = () => w.calls.filter((call) => /^(rename|pin|fork|close) /.test(call))
  return {
    ...w,
    one,
    two,
    three,
    row,
    actions,
    does: (id: string, action: ChatAction) => actOn(app, row(id), action),
    listed: () => keys(app.threads.groups()),
    archived: () => keys([app.threads.side("all").archived]),
    chats: () => app.threads.chats!.map((chat) => [chat.id, chat.title, chat.pinned]),
    enter: async (text: string) => {
      app.composer.type(text)
      await app.composer.enter()
    },
  }
}

test("/rename, /pin and /unpin are calls to the thread shown, and every list has the result", async () => {
  const w = await world()
  expect(w.chats()).toEqual([[w.one, "One", false], [w.two, "Two", false], [w.three, "Three", false]])
  await w.app.session.open({ session_id: w.two, cwd: FOLDER, title: "Two" })
  await w.enter("/rename A better name")
  await waitFor(() => w.text("h1.title") === "A better name", "the title")
  await w.enter("/pin")
  await waitFor(() => w.listed()[0] === w.two, "the pinned one first")
  expect(w.listed()).toEqual([w.two, w.one, w.three])
  expect(w.chats()[0]).toEqual([w.two, "A better name", true])
  expect([w.text(".thread .thread-pin"), w.text(".thread .thread-title")]).toEqual(["pinned", "A better name|One|Three"])
  await w.enter("/unpin")
  await waitFor(() => w.listed()[0] === w.one, "the old order")
  expect(w.chats()).toEqual([[w.one, "One", false], [w.two, "A better name", false], [w.three, "Three", false]])
  expect(w.actions()).toEqual([`rename ${w.two} A better name`, `pin ${w.two} true`, `pin ${w.two} false`])
})

test("/rename alone makes the title a field; another client's name shows in every list", async () => {
  const w = await world()
  await w.enter("/rename")
  await waitFor(() => w.has("input.title-field"), "the field")
  expect(w.actions()).toEqual([])
  w.press("Escape")
  w.gw.set(w.three, "Thread", "title", "Named elsewhere", w.three)
  await waitFor(() => w.chats()[2]![1] === "Named elsewhere", "the name")
  expect(w.row(w.three).title).toBe("Named elsewhere")
})

test("a refused command says why, and its words are back in the box", async () => {
  const w = await world()
  w.ports.fork = async (thread) => {
    throw new Error(`${thread} cannot be forked: a turn is running`)
  }
  await w.enter("/fork")
  await waitFor(() => w.app.composer.said !== undefined, "the reason")
  expect(w.app.composer.said!.text).toContain("this chat cannot be forked: a turn is running")
  expect(w.app.composer.draft.text).toBe("/fork")
  await w.does(w.two, "fork")
  expect(w.app.tells.now?.text).toBe("Could not fork “Two”: this chat cannot be forked: a turn is running")
})

/** The entries of a thread's log. */
const entries = (thread: string, ...said: string[]): LogRecord[] =>
  said.map((text, i) => ({ thread, seq: BigInt(i + 2), kind: "test.event", actor: "", timeMs: 0n, payload: new TextEncoder().encode(JSON.stringify({ kind: "user", text })) }))
const createdBy = (init: MessageInitShape<typeof CreatedEventSchema>) => toBinary(CreatedEventSchema, create(CreatedEventSchema, { cwd: FOLDER, ...init }))

test("a fork opens once the server lists it, with the conversation so far; the thread it came from stays", async () => {
  const w = await world()
  const fork = `${w.one}-fork`
  w.ports.entries = async (thread, last) => (expect(last).toBe(3n), entries(thread, "before", "and after"))
  await w.enter("/fork Try it")
  await waitFor(() => w.actions().length === 1, "the call")
  expect(w.actions()).toEqual([`fork ${w.one} Try it`])
  expect(w.app.session.info?.session_id).toBe(w.one)
  w.ports.open = async (req) => ({ thread: req.thread! })
  w.gw.append(fork, "thread.created", createdBy({ title: "Try it", forkedFrom: w.one, fromSeq: 3n }))
  w.gw.set(fork, "Thread", "title", "Try it", fork)
  await waitFor(() => w.app.session.info?.session_id === fork, "the fork")
  const said = () => w.app.session.page!.transcript.items.map((item) => ("text" in item ? item.text : item.kind))
  expect(said()).toEqual(["before", "and after", "The chat was forked here."])
  say(w.gw, { kind: "user", text: "go on" } as Event, fork)
  await waitFor(() => said().at(-1) === "go on", "what is said next")
  expect(w.app.threads.get(w.one)).toBeDefined()
})

test("a fork of a chat that is not open opens too", async () => {
  const w = await world()
  await w.does(w.two, "fork")
  w.gw.set(`${w.two}-fork`, "Thread", "title", "fork: Two", w.two)
  await waitFor(() => w.app.session.info?.session_id === `${w.two}-fork`, "the fork")
})

test("a fork of a fork has all of it; what still waits there is not asked here, and what cannot be read is said", async () => {
  const [a, b] = ["h7://you/laptop/thread/a", "h7://you/laptop/thread/b"]
  const record = (thread: string, kind: string, payload: Uint8Array): LogRecord => ({ thread, seq: 1n, kind, actor: "", timeMs: 0n, payload })
  const event = (e: unknown) => record(a, "test.event", new TextEncoder().encode(JSON.stringify(e)))
  const logs: Record<string, LogRecord[]> = {
    [a]: [record(a, "thread.created", createdBy({})), event({ kind: "user", text: "first" }), event({ kind: "question", request_id: "q1" }), event({ kind: "approval_needed", request_id: "r1" }), event({ kind: "approval_resolved", request_id: "r1" })],
    [b]: [record(b, "thread.created", createdBy({ forkedFrom: a, fromSeq: 5n })), event({ kind: "user", text: "second" })],
  }
  const ports = { entries: async (thread: string) => logs[thread] ?? Promise.reject(new Error("no thread")) } as unknown as Ports
  const decoders = { decode: (e: LogRecord) => (e.kind === "test.event" ? [JSON.parse(new TextDecoder().decode(e.payload)) as Event] : logDecoders().decode(e)) }
  const before = async (from: string) => (await saidBefore(createdBy({ forkedFrom: from, fromSeq: 2n }), ports, decoders, NO_CATALOG)).map((e) => ("text" in e ? e.text : e.kind))
  expect(await before(b)).toEqual(["first", "approval_needed", "approval_resolved", "The chat was forked here.", "second", "The chat was forked here."])
  expect(await before("h7://you/laptop/thread/gone")).toEqual(["Could not read what was said before the fork: no thread"])
  expect(await saidBefore(createdBy({}), ports, decoders, NO_CATALOG)).toEqual([])
})

test("a closed chat goes under the archived ones, and is among the threads again once it is opened or works", async () => {
  const w = await world()
  await w.does(w.one, "close")
  expect(w.actions()).toEqual([`close ${w.one}`])
  expect(w.app.session.info).toBeUndefined()
  expect([w.listed(), w.archived()]).toEqual([[w.two, w.three], [`chat:${w.one}`]])
  expect(w.row(w.one).title).toBe("One")
  // The name and the pin are no work.
  await w.does(w.one, "pin")
  await waitFor(() => w.row(w.one).pinned, "the pin")
  expect(w.archived()).toEqual([`chat:${w.one}`])
  await w.app.session.open(w.row(w.one).target)
  expect(w.app.session.info?.session_id).toBe(w.one)
  expect([w.listed(), w.archived()]).toEqual([[w.one, w.two, w.three], []])
  await w.does(w.one, "close")
  w.gw.set(w.one, "Thread", "status", "running", w.one)
  await waitFor(() => w.listed().includes(w.one), "the thread at work")
})

test("a close the server refuses leaves the chat open and followed", async () => {
  const w = await world()
  w.ports.close = async () => {
    throw new Error("denied")
  }
  await w.does(w.one, "close")
  expect(w.app.tells.now?.text).toBe("Could not close “One”: denied")
  expect([w.app.session.info?.session_id, w.archived()]).toEqual([w.one, []])
  say(w.gw, { kind: "user", text: "still here" } as Event, w.one)
  await waitFor(() => w.app.session.page!.transcript.items.length === 2, "what is said next")
})

test("what was closed is known at the next start, until somebody wrote there", () => {
  const kept = new Map<string, string>()
  const before = Object.getOwnPropertyDescriptor(globalThis, "localStorage")
  Object.defineProperty(globalThis, "localStorage", { value: { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) }, configurable: true })
  try {
    const info = sessionInfo("a", { since_ms: 5 })
    new Closed().add(info)
    const next = new Closed()
    expect(next.has(info)).toBe(true)
    expect(next.has({ ...info, busy: true })).toBe(false)
    expect(next.has({ ...info, since_ms: Date.now() + 1000 })).toBe(false)
    expect([next.delete("a"), next.delete("a"), new Closed().has(info)]).toEqual([true, false, false])
    kept.set("h7.closed", "{")
    expect(new Closed().has(info)).toBe(false)
  } finally {
    if (before) Object.defineProperty(globalThis, "localStorage", before)
    else delete (globalThis as { localStorage?: unknown }).localStorage
  }
})

test("the menu of a row: only the chat shown can be closed, and one at work says what that does", async () => {
  const w = await world()
  const items = (id: string) => actionsOf(w.app, w.row(id)).map((item) => item.id)
  expect(items(w.one)).toEqual(["rename", "pin", "fork", "close"])
  expect(items(w.two)).toEqual(["rename", "pin", "fork"])
  w.gw.set(w.one, "Thread", "status", "running", w.one)
  await waitFor(() => w.row(w.one).mark === "working", "the work")
  expect(actionsOf(w.app, w.row(w.one)).at(-1)!.note).toContain("Stops what it is doing")
})

test("the menu opens with its button and with the menu key, moves by its own keys and gives them back to the row", async () => {
  const w = await world()
  const labels = () => w.text(".side-menu .menu-label")
  const rows = w.all(".thread")
  rows[1]!.focus()
  expect(w.press("F10", { shiftKey: true }).defaultPrevented).toBe(true)
  expect(labels()).toBe("Rename|Pin|Fork")
  expect(w.focused().textContent).toBe("Rename")
  w.press("ArrowDown")
  expect(w.focused().textContent).toBe("Pin")
  w.press("Enter")
  expect(w.has(".side-menu")).toBe(false)
  expect(w.focused()).toBe(rows[1]!)
  await waitFor(() => w.listed()[0] === w.two, "the pin")
  w.all(".thread-more")[0]!.click()
  expect(labels()).toBe("Rename|Unpin|Fork")
  w.press("Escape")
  expect([w.has(".side-menu"), w.app.session.info?.session_id]).toEqual([false, w.one])
})

test("Rename in the menu of another chat opens it, with its title as a field", async () => {
  const w = await world()
  await w.does(w.two, "rename")
  expect(w.app.session.info?.session_id).toBe(w.two)
  expect([w.focused().matches("input.title-field"), w.focused().value]).toEqual([true, "Two"])
  w.write("Second")
  w.press("Enter")
  await waitFor(() => w.row(w.two).title === "Second", "the name")
  expect(w.actions()).toEqual([`rename ${w.two} Second`])
})

test("a chat made outside H7 has no menu and no field for its name, and the commands say why", async () => {
  const w = await world()
  const stored = { id: "abc", title: "Plain", cwd: FOLDER, updated_at: 1, pinned: false }
  w.ports.stored = { has: (id) => id === "abc", thread: async () => undefined, open: async () => ({ session: { ...sessionInfo("abc"), chat_id: "abc", title: "Plain" }, transcript: [] }) }
  w.ports.listChats = async () => [stored]
  await w.app.threads.loadChats()
  expect(actionsOf(w.app, w.row("abc"))).toEqual([])
  await w.app.session.open(w.row("abc").target)
  expect([w.app.session.info?.session_id, renames(w.app.session.info), w.has("button.title-name")]).toEqual(["abc", undefined, false])
  for (const name of ["rename", "pin", "fork"]) {
    const refused = await w.app.link.request({ type: "command.run", session_id: "abc", cwd: FOLDER, name, args: "x" }).catch((error: Error) => error.message)
    expect(refused).toBe(READ_ONLY)
  }
  expect(w.actions()).toEqual([])
})
