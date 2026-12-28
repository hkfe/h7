// Chats made in Claude Code outside H7, on the 0.6 link (src/connection/sdk/stored.ts):
// listed beside the threads, opened to be read, and nothing is sent there.

import { afterEach, expect, test } from "bun:test"
import { create, type MessageInitShape, toBinary, type DescMessage } from "@bufbuild/protobuf"
import * as hs from "@h7/client/pb/h7/svc/history_pb"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import * as ths from "@h7/client/pb/h7/svc/threads_pb"
import type { Transport } from "@h7/client/gen"

import { READ_ONLY } from "../src/connection/read_only"
import { portsOver } from "../src/connection/sdk/ports"
import { SdkServer } from "../src/connection/sdk/server"
import { STORED_ENTRIES, Stored, storedEvents } from "../src/connection/sdk/stored"
import { App } from "../src/state/app"
import { archivedOf, linesOf } from "../src/state/threads"
import { waitFor } from "./helpers"
import { noNative } from "./mock"
import { decoders, fakeClient, fakePorts, sdkGateway } from "./sdk_fakes"

const bin = <T extends DescMessage>(schema: T, init: MessageInitShape<T>) => toBinary(schema, create(schema, init))
const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

/** A server with these stored chats; `logs`: each thread's entries. */
function transport(chats: string[], logs: Record<string, { kind: string; payload: Uint8Array }[]> = {}, refuse = false) {
  const asked: string[] = []
  const t = {
    call: async (service: string, method: string) => {
      asked.push(`${service}.${method}`)
      if (method === "list" && service === "threads") return bin(ths.ListReplySchema, { threads: Object.keys(logs).map((address, i) => ({ address, headSeq: 1n, updatedMs: BigInt(i) })) })
      if (refuse) throw new Error("no history")
      if (method === "list") return bin(hs.ListReplySchema, { chats: chats.map((id) => ({ id, backend: "claude", title: `chat ${id}`, cwd: "/work", modifiedMs: 7n })) })
      return bin(hs.ReadReplySchema, { entries: [{ kind: "user", text: "hello" }, { kind: "tool_call", tool: "Bash", text: '{"command":"ls"}' }, { kind: "tool_result", text: "a.txt" }, { kind: "text", text: "one file" }] })
    },
    stream: (_service: string, _method: string, req: Uint8Array) =>
      (async function* () {
        const { thread, limit } = (await import("@bufbuild/protobuf")).fromBinary(ths.TranscriptRequestSchema, req)
        asked.push(`log ${thread.split("/").at(-1)} ${limit}`)
        const entries = logs[thread] ?? []
        for (const [i, entry] of (limit ? entries.slice(0, limit) : entries).entries()) yield bin(ths.TranscriptReplySchema, { entry: { seq: BigInt(i + 1), ...entry } })
      })(),
  } as unknown as Transport
  return { t, asked }
}

const created = { kind: "thread.created", payload: bin(th.CreatedEventSchema, { cwd: "/work", backend: "claude", title: "mine" }) }
const started = (sessionId: string) => ({ kind: "thread.session_started", payload: bin(th.SessionStartedEventSchema, { sessionId }) })
const text = { kind: "thread.text", payload: new Uint8Array() }

test("the stored chats are listed beside the threads, but not those that are a thread's own", async () => {
  const [live, imported] = ["h7://you/laptop/thread/01a", "h7://you/laptop/thread/v05-s1-2"]
  const { t, asked } = transport(["outside", "of-live", "of-imported"], { [live]: [created, text, started("of-live")], [imported]: [created, ...Array.from({ length: 30 }, () => text), started("of-imported")] })
  const ports = portsOver(t)
  const ids = async () => (await ports.listChats("/work", "all")).map((chat) => chat.id).sort()
  expect(await ids()).toEqual([live, imported, "outside"].sort())
  expect((await ports.listChats("/work", "here")).length).toBe(3)
  expect(await ports.listChats("/elsewhere", "here")).toEqual([])
  // The whole log of an imported thread is read once.
  expect(asked.filter((one) => one.startsWith("log v05-s1-2"))).toEqual(["log v05-s1-2 0", "log v05-s1-2 1", "log v05-s1-2 1"])
})

test("a server that cannot read the stored chats lists its threads all the same", async () => {
  const thread = "h7://you/laptop/thread/01a"
  const { t } = transport([], { [thread]: [created] }, true)
  expect((await portsOver(t).listChats("/work", "all")).map((chat) => chat.id)).toEqual([thread])
})

test("a stored chat's entries are the page's events, each result with its call", () => {
  const entry = (kind: string, words = "", tool?: string, isError = false) => ({ kind, text: words, tool, isError })
  expect(storedEvents([entry("tool_result", "of an earlier call"), entry("tool_call", '{"a":1}', "A"), entry("tool_call", '{"b":"cu', "B"), entry("tool_result", "ra"), entry("tool_result", "rb", undefined, true), entry("compacted"), entry("newer kind")])).toEqual([
    { kind: "tool_call", id: "stored-1", name: "A", input: { a: 1 } },
    { kind: "tool_call", id: "stored-2", name: "B", input: { input: '{"b":"cu' } },
    { kind: "tool_result", id: "stored-1", output: "ra", is_error: false },
    { kind: "tool_result", id: "stored-2", output: "rb", is_error: true },
    { kind: "notice", text: "The chat was compacted here.", level: "info" },
  ])
  expect(storedEvents(Array.from({ length: STORED_ENTRIES }, () => entry("text", "x")))[0]).toMatchObject({ kind: "notice" })
})

test("a stored chat opens to be read, keeps what is written there, and gives way to a thread", async () => {
  const { gw, threads } = await sdkGateway(["one"])
  const calls: string[] = []
  const stored = new Stored(transport(["outside"]).t)
  const ports = { ...fakePorts(calls, gw), stored, listChats: async () => stored.list(new Set()) }
  const server = new SdkServer(await fakeClient(gw), ports, decoders)
  closers.push(() => server.close())
  const app = new App(server, noNative)
  await app.enter()
  await waitFor(() => app.threads.get(threads[0]!) !== undefined, "the thread listed")
  await app.threads.loadChats()
  await app.session.open({ chat_id: "outside", cwd: "/work", title: "chat outside" })
  expect(app.session.problem).toBeUndefined()
  expect(app.session.info).toMatchObject({ session_id: "outside", title: "chat outside", cwd: "/work", busy: false })
  expect(app.session.page?.transcript.items.map((item) => item.kind)).toEqual(["user", "tool", "assistant"])

  // Its row is the current one, and a new list of the threads leaves it open.
  const lines = linesOf([archivedOf(app.threads.sessions, app.threads.chats ?? [])], { sessionId: "outside" } as Parameters<typeof linesOf>[1])
  expect(lines.filter((line) => line.kind === "thread" && line.current).map((line) => line.key)).toEqual(["thread:chat:outside"])
  app.session.threadsChanged({ type: "sessions_changed", sessions: [], full: true })
  expect(app.session.info?.session_id).toBe("outside")

  app.composer.type("go on")
  await app.composer.enter()
  expect(app.composer.said?.text).toContain(READ_ONLY)
  expect(app.composer.draft.text).toBe("go on")
  expect(calls.filter((call) => call.startsWith("send"))).toEqual([])
  await expect(server.select("outside", { options: { mode: "plan" } })).rejects.toThrow(READ_ONLY)

  await app.session.open({ session_id: threads[0]!, cwd: "/work", title: "one" })
  expect(app.session.info?.session_id).toBe(threads[0]!)
  await app.session.open({ chat_id: "outside", cwd: "/work", title: "chat outside" })
  expect(app.session.info?.session_id).toBe("outside")
})
