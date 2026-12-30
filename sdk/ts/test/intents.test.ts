import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import {
  Address,
  type Ask,
  type AskResult,
  commandReplyOf,
  DeclineReason,
  type Declined,
  DONE,
  type Done,
  H7Client,
  H7Error,
  IntentHandler,
  IntentKind,
  type IntentSurface,
  newSeed,
  type Note,
  NOTE_TTL_MS,
  Outcome,
  type Reply,
  serviceAddress,
  Signal,
  signerFromSeed,
  ToastQueue,
  Tone,
  type View,
  ViewKind,
  Warnings,
} from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import { Action as RunAction, RunReplySchema } from "../src/gen/pb/h7/svc/commands_pb.js"
import { CommandReplySchema, NoteSchema } from "../src/gen/pb/h7/svc/intents_pb.js"
import { KeyReplySchema, KeyRequestSchema } from "../src/gen/pb/h7/svc/plugin_pb.js"
import { fakeClock } from "../src/testing/clock"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const THREAD = "h7://you/laptop/thread/t1"
const PANEL: View = { kind: ViewKind.MOUNT, plugin: "manager", mount: "panel.plugins" } as View

const settle = () => new Promise<void>((resolve) => setImmediate(resolve))

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

/** A surface that records each call and answers what the test set. */
class Recorder implements IntentSurface {
  readonly calls: string[] = []
  readonly replies: Reply[] = []
  readonly notes: Note[] = []
  declineOpen: Declined | undefined
  askWith: Promise<AskResult> | Declined = Promise.resolve({ cancelled: true })

  open(view: View): Done | Declined {
    this.calls.push(`open ${view.kind} ${view.mount ?? ""}`)
    return this.declineOpen ?? DONE
  }
  focus(view: View): Done {
    this.calls.push(`focus ${view.kind} ${view.mount ?? ""}`)
    return DONE
  }
  close(view: View): Done {
    this.calls.push(`close ${view.kind} ${view.mount ?? ""}`)
    return DONE
  }
  ask(ask: Ask): Promise<AskResult> | Declined {
    this.calls.push(`ask ${ask.question}`)
    return this.askWith
  }
  reply(reply: Reply): Done {
    this.calls.push(`reply ${reply.text}`)
    this.replies.push(reply)
    return DONE
  }
  notify(note: Note): Done {
    this.calls.push(`notify ${note.text}`)
    this.notes.push(note)
    return DONE
  }
}

async function setup() {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({
    endpoint: "mem:",
    client: ME,
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(NODE, service)),
  })
  open.push(c)
  const surface = new Recorder()
  const warnings = new Warnings()
  const handler = new IntentHandler(c, surface, { name: "tui", warnings })
  return { gw, c, surface, warnings, handler }
}

/** Sends one intent on the attach stream and waits until the client has it. */
async function push(gw: FakeGateway, c: H7Client, intent: Parameters<FakeGateway["intent"]>[0]): Promise<void> {
  const got = c.intents.next()
  gw.intent(intent)
  await got
  await settle()
}

test("an intent is done once per id, even when sent again", async () => {
  const { gw, c, surface } = await setup()
  await push(gw, c, { id: "i1", kind: IntentKind.OPEN, from: "plugin:manager", view: PANEL })
  await push(gw, c, { id: "i1", kind: IntentKind.OPEN, from: "plugin:manager", view: PANEL })
  await push(gw, c, { id: "i2", kind: IntentKind.CLOSE, from: "plugin:manager", view: PANEL })
  await push(gw, c, { id: "i3", kind: IntentKind.FOCUS, from: "plugin:manager", view: PANEL })
  expect(surface.calls).toEqual([`open ${ViewKind.MOUNT} panel.plugins`, `close ${ViewKind.MOUNT} panel.plugins`, `focus ${ViewKind.MOUNT} panel.plugins`])
})

test("a declined view tells the server, raises a warning and shows one line in this window", async () => {
  const { gw, c, surface, warnings } = await setup()
  surface.declineOpen = { declined: DeclineReason.NO_ROOM, detail: "the terminal is 40 columns wide" }
  await push(gw, c, { id: "i1", kind: IntentKind.OPEN, from: "plugin:manager", view: PANEL })
  await settle()
  expect(gw.declines).toEqual([{ intent: "i1", reason: DeclineReason.NO_ROOM, detail: "the terminal is 40 columns wide", from: ME.toString() }])
  expect(warnings.current()).toEqual([{ kind: "intent_declined", detail: "open:no_room" }])
  expect(surface.replies.map((r) => [r.text, r.tone, r.code])).toEqual([["tui cannot open: the terminal is 40 columns wide", Tone.WARN, "h7/intent_declined"]])
})

test("an intent kind this client does not know is declined as too old", async () => {
  const { gw, c, surface, warnings } = await setup()
  await push(gw, c, { id: "i9", kind: 99 as IntentKind, from: "server" })
  await settle()
  expect(gw.declines.map((d) => [d.intent, d.reason])).toEqual([["i9", DeclineReason.TOO_OLD]])
  expect(warnings.current().map((w) => [w.kind, w.detail])).toEqual([
    ["unknown_intent", "99"],
    ["intent_declined", "99:too_old"],
  ])
  expect(surface.replies).toHaveLength(1)
})

test("a known kind without its part is declined as too old", async () => {
  const { gw, c, surface } = await setup()
  await push(gw, c, { id: "i1", kind: IntentKind.OPEN, from: "server" })
  await settle()
  expect(gw.declines.map((d) => [d.intent, d.reason, d.detail])).toEqual([["i1", DeclineReason.TOO_OLD, "it has no view"]])
  expect(surface.calls).toEqual(["reply tui cannot open: it has no view"])
})

test("an ask is answered through the prompt; a cancelled or declined ask sends nothing", async () => {
  const { gw, c, surface } = await setup()
  const P = `${THREAD}/prompt/p1`
  gw.set(P, "Prompt", "question", "Remove it?", THREAD)
  surface.askWith = Promise.resolve({ answer: "yes" })
  await push(gw, c, { id: "a1", kind: IntentKind.ASK, from: "plugin:manager", ask: { prompt: P, question: "Remove it?" } })
  await settle()
  expect(gw.answers.map((a) => [a.prompt, a.answer])).toEqual([[P, "yes"]])

  surface.askWith = Promise.resolve({ cancelled: true })
  await push(gw, c, { id: "a2", kind: IntentKind.ASK, from: "plugin:manager", ask: { prompt: P, question: "Again?" } })
  surface.askWith = { declined: DeclineReason.NO_INPUT, detail: "this window is read-only" }
  await push(gw, c, { id: "a3", kind: IntentKind.ASK, from: "plugin:manager", ask: { prompt: P, question: "Once more?" } })
  await settle()
  expect(gw.answers).toHaveLength(1)
  expect(gw.declines.map((d) => [d.intent, d.reason])).toEqual([["a3", DeclineReason.NO_INPUT]])
})

test("reply and notify reach the surface; a note also joins the toast queue", async () => {
  const { gw, c, surface, handler } = await setup()
  await push(gw, c, { id: "r1", kind: IntentKind.REPLY, from: "plugin:chats", reply: { text: "Renamed", tone: Tone.OK } })
  await push(gw, c, { id: "n1", kind: IntentKind.NOTIFY, from: "plugin:telemetry", note: { text: "Synced", tone: Tone.NORMAL, ttlMs: 0 } })
  expect(surface.calls).toEqual(["reply Renamed", "notify Synced"])
  expect(handler.toasts.current().map((t) => t.text)).toEqual(["Synced"])
})

test("a command reply's intents are done in order and its outcome returned", async () => {
  const { surface, handler } = await setup()
  const reply = create(CommandReplySchema, {
    outcome: Outcome.HANDLED,
    intents: [
      { id: "c1", kind: IntentKind.OPEN, from: "plugin:manager", view: PANEL },
      { id: "c2", kind: IntentKind.REPLY, from: "plugin:manager", reply: { text: "Opened", tone: Tone.NORMAL } },
    ],
  })
  expect(handler.handle(reply).outcome).toBe(Outcome.HANDLED)
  expect(surface.calls).toEqual([`open ${ViewKind.MOUNT} panel.plugins`, "reply Opened"])
  const agent = handler.handle(create(RunReplySchema, { reply: { outcome: Outcome.SEND_TO_AGENT, message: "hello" } }))
  expect([agent.outcome, agent.message]).toEqual([Outcome.SEND_TO_AGENT, "hello"])
})

test("an older server's run reply without reply reads as handled from text and action", () => {
  const show = commandReplyOf(create(RunReplySchema, { text: "H7 0.5.3", action: RunAction.SHOW }))
  expect(show.outcome).toBe(Outcome.HANDLED)
  expect(show.intents.map((i) => [i.kind, i.reply?.text])).toEqual([[IntentKind.REPLY, "H7 0.5.3"]])
  const help = commandReplyOf(create(RunReplySchema, { text: "/help  Keys and commands", action: RunAction.HELP }))
  expect(help.intents.map((i) => [i.kind, i.view?.kind])).toEqual([[IntentKind.OPEN, ViewKind.HELP]])
  const quit = commandReplyOf(create(RunReplySchema, { action: RunAction.QUIT }))
  expect([quit.outcome, quit.intents.length]).toEqual([Outcome.HANDLED, 0])
  // A new server's reply is used as sent; the old fields beside it are not read.
  const sent = create(RunReplySchema, { text: "x", action: RunAction.SHOW, reply: { outcome: Outcome.PENDING, request: "q1" } })
  expect(commandReplyOf(sent)).toBe(sent.reply!)
})

test("an older server's reply is done each time: its intents have no id to repeat", async () => {
  const { surface, handler } = await setup()
  const old = create(RunReplySchema, { text: "done", action: RunAction.SHOW })
  handler.handle(old)
  handler.handle(old)
  expect(surface.calls).toEqual(["reply done", "reply done"])
})

test("a plugin action press calls plugin.key at the plugin and handles its reply", async () => {
  const { gw, surface, handler } = await setup()
  const asked: string[] = []
  gw.handle("git", "key", (args, from) => {
    const r = fromBinary(KeyRequestSchema, args)
    asked.push(`${from.toString()} ${r.action} ${r.thread ?? ""}`)
    return toBinary(KeyReplySchema, create(KeyReplySchema, { ran: true, reply: { outcome: Outcome.HANDLED, intents: [{ id: "k1", kind: IntentKind.REPLY, from: "plugin:git", reply: { text: "Staged", tone: Tone.OK } }] } }))
  })
  const out = await handler.pressAction({ id: "git.stage", source: "plugin:git" }, THREAD)
  expect(asked).toEqual([`${ME.toString()} stage ${THREAD}`])
  expect(out.outcome).toBe(Outcome.HANDLED)
  expect(surface.calls).toEqual(["reply Staged"])
})

test("a plugin action the plugin did not run fails with its code; a built-in action is not a plugin's", async () => {
  const { gw, handler } = await setup()
  gw.handle("git", "key", () => toBinary(KeyReplySchema, create(KeyReplySchema, { ran: false })))
  const err = await handler.pressAction({ id: "git.stage", source: "plugin:git" }).catch((e: unknown) => e)
  expect(err).toBeInstanceOf(H7Error)
  expect([(err as H7Error).code, (err as H7Error).message]).toEqual(["h7/plugin_command_unhandled", "git did not answer stage"])
  const builtin = await handler.pressAction({ id: "actions.threads", source: "builtin" }).catch((e: unknown) => e)
  expect([(builtin as H7Error).code, (builtin as H7Error).message]).toEqual(["h7/sdk_not_plugin_action", "not a plugin's action: actions.threads"])
  gw.handle("git", "key", () => toBinary(KeyReplySchema, create(KeyReplySchema, { ran: true })))
  expect((await handler.pressAction({ id: "git.stage", source: "plugin:git" })).outcome).toBe(Outcome.HANDLED)
})

test("closed(view) sends intents.closed", async () => {
  const { gw, handler } = await setup()
  handler.closed(PANEL)
  await settle()
  expect(gw.closes.map((x) => [x.view?.kind, x.view?.plugin, x.view?.mount, x.from])).toEqual([[ViewKind.MOUNT, "manager", "panel.plugins", ME.toString()]])
})

test("dispose stops acting on intents", async () => {
  const { gw, c, surface, handler } = await setup()
  handler.dispose()
  await push(gw, c, { id: "i1", kind: IntentKind.OPEN, from: "plugin:manager", view: PANEL })
  expect(surface.calls).toEqual([])
})

const note = (text: string, extra: Partial<{ ttlMs: number; group: string; tone: Tone }> = {}) => create(NoteSchema, { text, tone: Tone.NORMAL, ttlMs: 0, ...extra })

test("a note expires after its ttl on the SDK clock; 0 means five seconds and no note lasts past a minute", () => {
  const clock = fakeClock()
  const q = new ToastQueue(clock)
  q.push(note("short", { ttlMs: 1_000 }))
  q.push(note("default"))
  q.push(note("long", { ttlMs: 600_000 }))
  expect(q.current().map((t) => t.text)).toEqual(["short", "default", "long"])
  clock.advance(1_000)
  expect(q.current().map((t) => t.text)).toEqual(["default", "long"])
  clock.advance(NOTE_TTL_MS - 1_000)
  expect(q.current().map((t) => t.text)).toEqual(["long"])
  clock.advance(60_000 - NOTE_TTL_MS)
  expect(q.current()).toEqual([])
})

test("a note of a group replaces the older one; at most four show and a dismissed one goes", () => {
  const clock = fakeClock()
  const q = new ToastQueue(clock)
  const fired: number[] = []
  q.changed.connect((all) => fired.push(all.length))
  q.push(note("sync 1", { group: "sync" }))
  q.push(note("a"))
  q.push(note("sync 2", { group: "sync" }))
  expect(q.current().map((t) => t.text)).toEqual(["a", "sync 2"])
  q.push(note("b"))
  q.push(note("c"))
  q.push(note("d"))
  expect(q.current().map((t) => t.text)).toEqual(["sync 2", "b", "c", "d"])
  q.dismiss(q.current()[0]!.id)
  expect(q.current().map((t) => t.text)).toEqual(["b", "c", "d"])
  // The replaced, dropped and dismissed notes left no timers behind.
  expect(clock.pending).toBe(3)
  expect(fired).toEqual([1, 2, 2, 3, 4, 4, 3])
})

test("an intent the surface throws on does not stop the next one", async () => {
  const { gw, c, surface } = await setup()
  const errors: unknown[] = []
  const old = Signal.onError
  Signal.onError = (e) => errors.push(e)
  try {
    surface.focus = () => {
      throw new Error("boom")
    }
    await push(gw, c, { id: "i1", kind: IntentKind.FOCUS, from: "server", view: PANEL })
    await push(gw, c, { id: "i2", kind: IntentKind.CLOSE, from: "server", view: PANEL })
  } finally {
    Signal.onError = old
  }
  expect(errors).toHaveLength(1)
  expect(surface.calls).toEqual([`close ${ViewKind.MOUNT} panel.plugins`])
})
