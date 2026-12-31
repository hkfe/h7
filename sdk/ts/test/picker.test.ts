// The replaceable picker (plugin API v3 9.3): the provider draws, the
// window answers.

import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import {
  Address,
  type Ask,
  AskForm,
  type AskPages,
  type AskResult,
  type Declined,
  DONE,
  type Done,
  H7Client,
  IntentHandler,
  IntentKind,
  type IntentSurface,
  newSeed,
  type Note,
  PICKER_DRAW_MS,
  pickerPlugin,
  type ProvidedPicker,
  type Reply,
  serviceAddress,
  signerFromSeed,
  type View,
  Warnings,
} from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import { AskChoiceSchema } from "../src/gen/pb/h7/svc/intents_pb.js"
import { AskPageReplySchema, AskPageRequestSchema, UiEventReplySchema, UiEventRequestSchema } from "../src/gen/pb/h7/svc/plugin_pb.js"
import { fakeClock } from "../src/testing/clock"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const THREAD = "h7://you/laptop/thread/t1"
const P = `${THREAD}/prompt/p1`

const settle = () => new Promise<void>((resolve) => setImmediate(resolve))
const choice = (id: string) => create(AskChoiceSchema, { id, label: id.toUpperCase() })

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

/** A surface that records each ask and the picker it came with. */
class Recorder implements IntentSurface {
  readonly asks: { question: string; pages?: AskPages; picker?: ProvidedPicker }[] = []
  readonly replies: Reply[] = []
  askWith: Promise<AskResult> = new Promise(() => {})

  open(_: View): Done {
    return DONE
  }
  focus(_: View): Done {
    return DONE
  }
  close(_: View): Done {
    return DONE
  }
  ask(ask: Ask, pages?: AskPages, picker?: ProvidedPicker): Promise<AskResult> | Declined {
    this.asks.push({ question: ask.question, ...(pages ? { pages } : {}), ...(picker ? { picker } : {}) })
    return this.askWith
  }
  reply(reply: Reply): Done {
    this.replies.push(reply)
    return DONE
  }
  notify(_: Note): Done {
    return DONE
  }
}

/**
 * A client whose ui/picker names `provider`. The fake provider `fuzzy`
 * hears each ui_event; `draw()` stands for its mount drawing in the replica.
 * As the server, it sends a tree only when it changed (`fuzzy.same`).
 */
async function setup(provider: string | null = "fuzzy") {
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
  const clock = fakeClock()
  const watchers = new Set<() => void>()
  const heard: string[] = []
  const fuzzy = { drawOnShow: true, fail: false, same: false, drawn: false }
  gw.handle("fuzzy", "ui_event", (args) => {
    const r = fromBinary(UiEventRequestSchema, args)
    heard.push(`${r.mount} ${r.kind} ${r.value}`)
    if (fuzzy.fail) throw Object.assign(new Error("fuzzy: OnAsk failed"), { code: "h7/plugin_error" })
    if (r.kind === "ask_shown" && fuzzy.drawOnShow && !fuzzy.same) queueMicrotask(() => draw())
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled: true }))
  })
  const draw = () => {
    fuzzy.drawn = true
    for (const w of [...watchers]) w()
  }
  const handler = new IntentHandler(c, surface, {
    name: "tui",
    warnings,
    clock,
    picker: {
      provider: () => provider ?? undefined,
      watch: (plugin, mount, drew) => {
        expect([plugin, mount]).toEqual(["fuzzy", "picker"])
        watchers.add(drew)
        return () => void watchers.delete(drew)
      },
      drawn: (plugin, mount) => {
        expect([plugin, mount]).toEqual(["fuzzy", "picker"])
        return fuzzy.drawn
      },
    },
  })
  return { gw, c, surface, warnings, clock, handler, heard, fuzzy }
}

async function push(gw: FakeGateway, c: H7Client, intent: Parameters<FakeGateway["intent"]>[0]): Promise<void> {
  const got = c.intents.next()
  gw.intent(intent)
  await got
  await settle()
  await settle()
}

const pick = (form: AskForm = AskForm.PICK, more: Partial<{ source: string }> = {}) => ({
  prompt: P,
  form,
  question: "Which?",
  ...(more.source ? { source: more.source } : { choices: [choice("a"), choice("b")] }),
})

test("pickerPlugin: the plugin ui/picker names among its choices; client, none or a gone one is the window's own", () => {
  const o = (value?: string) => [{ id: "ui/picker", ...(value === undefined ? {} : { value }), choices: [{ value: "client" }, { value: "fuzzy" }] }]
  expect(pickerPlugin(o("fuzzy"))).toBe("fuzzy")
  expect(pickerPlugin(o("client"))).toBeUndefined()
  expect(pickerPlugin(o())).toBeUndefined()
  expect(pickerPlugin(o("gone"))).toBeUndefined()
  expect(pickerPlugin([])).toBeUndefined()
})

test("a provider draws a pick and the window's confirm answers it", async () => {
  const { gw, c, surface, handler, heard } = await setup()
  gw.set(P, "Prompt", "question", "Which?", THREAD)
  let answer: (r: AskResult) => void = () => {}
  surface.askWith = new Promise((resolve) => (answer = resolve))
  await push(gw, c, { id: "a1", kind: IntentKind.ASK, from: "plugin:git", ask: pick() })
  // The window shows the ask once the provider drew it, with the provider.
  expect(surface.asks.map((a) => [a.question, a.picker?.plugin, a.picker?.mount])).toEqual([["Which?", "fuzzy", "picker"]])
  expect(heard).toEqual([`picker ask_shown {"Prompt":"${P}","Form":"pick","Question":"Which?","Choices":[{"Id":"a","Label":"A"},{"Id":"b","Label":"B"}]}`])
  // The window feeds what is typed and highlighted.
  handler.query(P, "b")
  await handler.highlight(P, "b")
  await settle()
  expect(heard.slice(1)).toEqual(['picker ask_query {"Text":"b"}', 'picker ask_highlight {"Id":"b"}'])
  // The person confirms in the window: the SDK answers the prompt.
  answer({ answer: "b" })
  await settle()
  await settle()
  expect(gw.answers.map((a) => [a.prompt, a.answer])).toEqual([[P, "b"]])
})

test("a provider that draws the same tree for the next ask (nothing is sent) still draws it", async () => {
  const { gw, c, surface, warnings, clock, heard, fuzzy } = await setup()
  await push(gw, c, { id: "d1", kind: IntentKind.ASK, from: "plugin:git", ask: pick() })
  expect(surface.asks.map((a) => a.picker?.plugin)).toEqual(["fuzzy"])
  // The same choices again: the tree is the same, so no change comes.
  fuzzy.same = true
  const P2 = `${THREAD}/prompt/p2`
  await push(gw, c, { id: "d2", kind: IntentKind.ASK, from: "plugin:git", ask: { ...pick(), prompt: P2 } })
  clock.advance(PICKER_DRAW_MS)
  await settle()
  expect(heard.filter((h) => h.includes("ask_shown"))).toHaveLength(2)
  expect(surface.asks.map((a) => a.picker?.plugin)).toEqual(["fuzzy", "fuzzy"])
  expect(warnings.current().filter((w) => w.kind === "picker_fault")).toEqual([])
})

test("an id the provider drew that is not in the ask is never sent", async () => {
  const { gw, c, surface } = await setup()
  gw.set(P, "Prompt", "question", "Which?", THREAD)
  surface.askWith = Promise.resolve({ answers: ["a", "evil"] })
  await push(gw, c, { id: "a2", kind: IntentKind.ASK, from: "plugin:git", ask: pick(AskForm.MULTI) })
  await settle()
  expect(surface.asks[0]?.picker?.plugin).toBe("fuzzy")
  expect(gw.answers).toEqual([])
  expect(surface.replies.map((r) => r.text)).toEqual(['"evil" is not one of the ask\'s choices'])
})

test("a confirm, a text and the server's own asks never go to the provider", async () => {
  const { gw, c, surface, heard } = await setup()
  await push(gw, c, { id: "c1", kind: IntentKind.ASK, from: "plugin:git", ask: { prompt: P, form: AskForm.CONFIRM, question: "Delete?" } })
  await push(gw, c, { id: "c2", kind: IntentKind.ASK, from: "plugin:git", ask: { prompt: `${P}x`, form: AskForm.TEXT, question: "Name?" } })
  // Consent, install and trust asks come from the server.
  await push(gw, c, { id: "c3", kind: IntentKind.ASK, from: "server", ask: { ...pick(), prompt: `${P}y`, question: "Allow git to read files?" } })
  expect(surface.asks.map((a) => [a.question, a.picker === undefined])).toEqual([
    ["Delete?", true],
    ["Name?", true],
    ["Allow git to read files?", true],
  ])
  expect(heard).toEqual([])
})

test("with ui/picker on the window's own, the window draws every ask", async () => {
  const { gw, c, surface, heard } = await setup(null)
  await push(gw, c, { id: "n1", kind: IntentKind.ASK, from: "plugin:git", ask: pick() })
  expect(surface.asks.map((a) => a.picker)).toEqual([undefined])
  expect(heard).toEqual([])
})

test("a provider that does not draw within 500 ms gives way to the window's own picker, counted against it", async () => {
  const { gw, c, surface, warnings, clock, fuzzy } = await setup()
  fuzzy.drawOnShow = false
  await push(gw, c, { id: "s1", kind: IntentKind.ASK, from: "plugin:git", ask: pick() })
  expect(surface.asks).toEqual([])
  clock.advance(PICKER_DRAW_MS - 1)
  await settle()
  expect(surface.asks).toEqual([])
  clock.advance(1)
  await settle()
  expect(surface.asks.map((a) => [a.question, a.picker])).toEqual([["Which?", undefined]])
  expect(warnings.current().map((w) => [w.kind, w.plugin, w.address, w.detail])).toEqual([["picker_fault", "fuzzy", P, "slow"]])
})

test("a provider that faults gives way at once; one that faults after it drew falls back too", async () => {
  const { gw, c, surface, warnings, fuzzy, handler } = await setup()
  fuzzy.fail = true
  await push(gw, c, { id: "f1", kind: IntentKind.ASK, from: "plugin:git", ask: pick() })
  expect(surface.asks.map((a) => a.picker)).toEqual([undefined])
  expect(warnings.current().map((w) => [w.kind, w.detail])).toEqual([["picker_fault", "fault"]])

  fuzzy.fail = false
  const P2 = `${THREAD}/prompt/p2`
  await push(gw, c, { id: "f2", kind: IntentKind.ASK, from: "plugin:git", ask: { ...pick(), prompt: P2 } })
  const picker = surface.asks[1]?.picker
  expect(picker?.plugin).toBe("fuzzy")
  const fell: string[] = []
  picker!.fellBack.connect((why) => fell.push(why))
  fuzzy.fail = true
  await handler.highlight(P2, "a")
  await settle()
  expect(fell).toEqual(["fault"])
  expect(warnings.current().map((w) => [w.kind, w.address, w.detail])).toContainEqual(["picker_fault", P2, "fault"])
})

test("a paged ask's provider gets the rows the window lists, and only their ids are sent", async () => {
  const { gw, c, surface, handler, heard } = await setup()
  let paged = 0
  gw.handle("git", "ask_page", (args) => {
    const r = fromBinary(AskPageRequestSchema, args)
    paged++
    const ids = ["item-1", "item-2", "item-3"].filter((id) => id.includes(r.query))
    return toBinary(AskPageReplySchema, create(AskPageReplySchema, { choices: ids.map(choice), more: true }))
  })
  gw.set(P, "Prompt", "question", "Which?", THREAD)
  let answer: (r: AskResult) => void = () => {}
  surface.askWith = new Promise((resolve) => (answer = resolve))
  await push(gw, c, { id: "p1", kind: IntentKind.ASK, from: "plugin:git", ask: pick(AskForm.PICK, { source: "git" }) })
  await settle()
  expect(heard).toEqual([`picker ask_shown {"Prompt":"${P}","Form":"pick","Question":"Which?","Source":"git"}`])
  // The window pages, then hands the provider what it lists.
  const shown = surface.asks[0]!
  const page = await shown.pages!.page("", 0)
  shown.picker!.listed(page.choices, page.more)
  await settle()
  expect(heard[1]).toBe('picker ask_query {"Text":"","Choices":[{"Id":"item-1","Label":"ITEM-1"},{"Id":"item-2","Label":"ITEM-2"},{"Id":"item-3","Label":"ITEM-3"}],"More":true}')
  // Typing filters in the window and the provider alike: no paging per key.
  handler.query(P, "3")
  await settle()
  await settle()
  expect(heard[2]).toBe('picker ask_query {"Text":"3"}')
  expect(paged).toBe(1)
  answer({ answer: "item-3" })
  await settle()
  await settle()
  expect(gw.answers.map((a) => a.answer)).toEqual(["item-3"])
})
