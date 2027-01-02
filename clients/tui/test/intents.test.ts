// Intents in the TUI (contract spec 5.6): each ViewKind opens, focuses and
// closes in the window; an ask shows as a question and its answer reaches
// the prompt; a reply is the line under the input; notes come from the
// SDK's queue; the person closing a view an intent opened tells the
// server. The shared scenarios (conformance.test.ts) run every intent kind
// and ViewKind too; these tests cover what the TUI does beyond them.

import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { ActionMode, ActionSchema, OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { AskChoiceSchema, AskForm, CommandReplySchema, type IntentSchema, IntentKind, Outcome, Tone, ViewKind, ViewSchema } from "@h7/client/pb/h7/svc/intents_pb"
import { Action as RunAction, RunReplySchema } from "@h7/client/pb/h7/svc/commands_pb"
import { AskPageReplySchema, AskPageRequestSchema, KeyReplySchema, KeyRequestSchema, UiEventReplySchema, UiEventRequestSchema } from "@h7/client/pb/h7/svc/plugin_pb"
import { UiComponent as C, UiNodeSchema, UiShow, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { TuiIntents, VIEW_WAIT_MS } from "../src/connection/intents"
import type { UiMessage } from "../src/connection/port"
import { THREADS_VIEW } from "../src/connection/sdk/agents"
import { ctrl } from "../src/input/key"
import { pluginRows, whichKey } from "../src/input/keymap"
import { GUARD_MS } from "../src/state/app"
import { pickerBox } from "../src/ui/picker"
import { changedUntil, hasText, press, type, waitFor } from "./helpers"
import { NODE, sdkWorld, T1 } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof sdkWorld>> | undefined
afterEach(() => {
  w?.close()
  w = undefined
})
type World = NonNullable<typeof w>

const PLUGIN = `${NODE}/plugin/demo`
const SCREEN = `${PLUGIN}/ui/main`
const CATALOG = `${NODE}/catalog/main`
const T2 = `${NODE}/thread/2`
const PROMPT = `${PLUGIN}/prompt/1`

const node = (n: MessageInitShape<typeof UiNodeSchema>) => toBinary(UiNodeSchema, create(UiNodeSchema, n))
const BUTTON = [node({ path: "", depth: 0, component: C.STACK }), node({ path: "0", depth: 1, component: C.BUTTON, text: "Go", events: ["press"] })]

let ids = 0
/** Sends an intent on the attach stream, as gateway.deliver does. */
function send(world: World, intent: Omit<MessageInitShape<typeof IntentSchema>, "id" | "from" | "$typeName">) {
  world.gw.intent({ id: `i${++ids}`, from: "plugin:demo", ...intent })
}

async function mount(world: World, address: string, slot: UiSlot, extra: Record<string, unknown> = {}) {
  world.gw.set(address, "Mount", "slot", slot)
  for (const [k, v] of Object.entries(extra)) world.gw.set(address, "Mount", k, v as never)
  world.gw.set(address, "Mount", "nodes", BUTTON)
  await changedUntil(world.app, () => world.app.uiMounts().some((m) => m.address === address && m.root !== undefined))
}

const MAIN = { kind: ViewKind.MOUNT, plugin: "demo", mount: "main" }

/** The open Prompt node the plugin host makes for an ask, under the plugin (it has no thread). */
function prompt(world: World, form: AskForm, choices: string[]) {
  world.gw.set(PROMPT, "Prompt", "form", BigInt(form))
  world.gw.set(PROMPT, "Prompt", "choices", choices)
  world.gw.set(PROMPT, "Prompt", "status", "open")
}

test("mount: open shows the screen and focuses it; esc closes it and tells the server", async () => {
  w = await sdkWorld()
  await mount(w, SCREEN, UiSlot.SCREEN, { title: "Demo" })
  send(w, { kind: IntentKind.OPEN, view: MAIN })
  await changedUntil(w.app, () => w!.app.browserMount()?.address === SCREEN)
  expect(w.app.mountFocus(SCREEN).focus).toBe("0")
  press(w.app, "escape")
  // Opened by an intent: esc leaves the screen, not for the plugin UI list.
  expect(w.app.uiBrowser).toBeUndefined()
  await waitFor(() => w!.gw.closes.length === 1, "intents.closed")
  expect(w.gw.closes[0]!.view).toMatchObject({ kind: ViewKind.MOUNT, plugin: "demo", mount: "main" })
})

test("mount: an open that comes before its mount waits for it", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: MAIN })
  await mount(w, SCREEN, UiSlot.SCREEN)
  await changedUntil(w.app, () => w!.app.browserMount()?.address === SCREEN)
  expect(w.gw.declines).toEqual([])
})

test("mount: a now screen closed by hand opens again on the next open; close closes it", async () => {
  w = await sdkWorld()
  await mount(w, SCREEN, UiSlot.SCREEN, { show: UiShow.NOW })
  expect(w.app.nowMount()?.address).toBe(SCREEN)
  press(w.app, "escape")
  expect(w.app.nowMount()).toBeUndefined()
  send(w, { kind: IntentKind.FOCUS, view: MAIN })
  await changedUntil(w.app, () => w!.app.nowMount()?.address === SCREEN)
  send(w, { kind: IntentKind.CLOSE, view: MAIN })
  await changedUntil(w.app, () => w!.app.nowMount() === undefined)
  // Closed by the plugin, not the person: the server hears nothing back.
  expect(w.gw.closes).toEqual([])
})

test("mount: a sidebar that takes keys gets them", async () => {
  w = await sdkWorld()
  const side = `${PLUGIN}/ui/side`
  await mount(w, side, UiSlot.SIDEBAR)
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.MOUNT, plugin: "demo", mount: "side" } })
  await changedUntil(w.app, () => w!.app.inlineFocused()?.address === side)
})

test("mount: one that never comes says so under the input, once it stops waiting", async () => {
  const ui: UiMessage[] = []
  let fire: (() => void) | undefined
  const surface = new TuiIntents(
    { mountAddress: () => undefined, hasThread: () => false, pickerProblem: () => undefined, pluginLog: async () => [], asked: () => {}, pack: () => {}, ui: (m) => ui.push(m) },
    { setTimer: (fn, ms) => ((fire = fn), expect(ms).toBe(VIEW_WAIT_MS), { cancel: () => (fire = undefined) }) },
  )
  expect(surface.open(create(ViewSchema, MAIN))).toEqual({ done: true })
  expect(ui).toEqual([])
  fire!()
  expect(ui.map((m) => m.piece)).toEqual([{ kind: "reply", text: "cannot open demo's main: it is not there", tone: "warn" }])
})

test("mount: a close before the mount comes stops the open waiting for it", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: MAIN })
  send(w, { kind: IntentKind.CLOSE, view: MAIN })
  await mount(w, SCREEN, UiSlot.SCREEN)
  // The mount came after the close: it does not open.
  await Bun.sleep(20)
  expect(w.app.browserMount()).toBeUndefined()
  expect(w.gw.declines).toEqual([])
})

test("thread: open shows the thread", async () => {
  w = await sdkWorld()
  w.gw.set(T2, "Thread", "title", "docs", T2)
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.THREAD, thread: T2 } })
  await waitFor(() => w!.app.session?.session_id === T2, "the thread")
})

test("picker: open shows the catalog's option; one the catalog does not list is not declined, but says so", async () => {
  w = await sdkWorld()
  w.gw.set(CATALOG, "Catalog", "settings", [toBinary(OptionSchema, create(OptionSchema, { id: "ui.theme", label: "Theme", kind: OptionKind.CHOICE, choices: [{ value: "dark", label: "Dark" }, { value: "light", label: "Light" }] }))])
  await waitFor(() => (w!.server.catalog?.settings().length ?? 0) > 0, "the catalog")
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PICKER, option: "ui.theme" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "option")
  press(w.app, "escape")
  await waitFor(() => w!.gw.closes.length === 1, "intents.closed")
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PICKER, option: "nothing" } })
  await changedUntil(w.app, () => w!.app.toastText() === "cannot open the picker for nothing: the catalog lists no option nothing for this chat")
  // The TUI declines nothing (spec 5.6).
  expect(w.gw.declines).toEqual([])
})

test("picker: ctrl+c on one an intent opened tells the server once; a picker the person opens later does not", async () => {
  w = await sdkWorld()
  w.gw.set(CATALOG, "Catalog", "settings", [toBinary(OptionSchema, create(OptionSchema, { id: "ui.theme", label: "Theme", kind: OptionKind.CHOICE, choices: [{ value: "dark", label: "Dark" }, { value: "light", label: "Light" }] }))])
  await waitFor(() => (w!.server.catalog?.settings().length ?? 0) > 0, "the catalog")
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PICKER, option: "ui.theme" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "option")
  press(w.app, ctrl("c"))
  expect(w.app.picker).toBeUndefined()
  await waitFor(() => w!.gw.closes.length === 1, "intents.closed")
  expect(w.gw.closes[0]!.view).toMatchObject({ kind: ViewKind.PICKER, option: "ui.theme" })
  // The person's own settings form, then esc: nothing an intent opened.
  w.app.runAction("actions.open_settings")
  expect(w.app.settings).toBeDefined()
  press(w.app, "escape")
  expect(w.app.settings).toBeUndefined()
  await Bun.sleep(20)
  expect(w.gw.closes).toHaveLength(1)
})

test("picker: the backends are the /backend list; close takes it away, esc tells the server", async () => {
  w = await sdkWorld()
  const BACKEND = { kind: ViewKind.PICKER, option: "backend" }
  const shown = () => w!.app.picker?.kind === "pick" && w!.app.picker.title === "coding agent"
  send(w, { kind: IntentKind.OPEN, view: BACKEND })
  await changedUntil(w.app, shown)
  // Focus on the list shown keeps it, once.
  send(w, { kind: IntentKind.FOCUS, view: BACKEND })
  await Bun.sleep(20)
  expect(shown()).toBe(true)
  expect(w.app.picks).toEqual([])
  send(w, { kind: IntentKind.CLOSE, view: BACKEND })
  await changedUntil(w.app, () => w!.app.picker === undefined)
  expect(w.gw.closes).toEqual([])
  send(w, { kind: IntentKind.OPEN, view: BACKEND })
  await changedUntil(w.app, shown)
  w.advance(GUARD_MS)
  press(w.app, "escape")
  expect(w.app.picker).toBeUndefined()
  await waitFor(() => w!.gw.closes.length === 1, "intents.closed")
  expect(w.gw.closes[0]!.view).toMatchObject(BACKEND)
})

test("settings: open shows the form; close closes it", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.SETTINGS } })
  await changedUntil(w.app, () => w!.app.settings !== undefined)
  send(w, { kind: IntentKind.CLOSE, view: { kind: ViewKind.SETTINGS } })
  await changedUntil(w.app, () => w!.app.settings === undefined)
  expect(w.gw.closes).toEqual([])
})

test("settings: esc and ctrl+c on the form an intent opened tell the server", async () => {
  w = await sdkWorld()
  for (const key of ["escape", ctrl("c")] as const) {
    send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.SETTINGS } })
    await changedUntil(w.app, () => w!.app.settings !== undefined)
    press(w.app, key)
    expect(w.app.settings).toBeUndefined()
  }
  await waitFor(() => w!.gw.closes.length === 2, "intents.closed twice")
  expect(w.gw.closes.map((c) => c.view?.kind)).toEqual([ViewKind.SETTINGS, ViewKind.SETTINGS])
})

test("plugins: an entry picked from the list an intent opened closes it once; the person's own list later does not", async () => {
  w = await sdkWorld()
  const side = `${PLUGIN}/ui/side`
  await mount(w, side, UiSlot.SIDEBAR)
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PLUGINS } })
  await changedUntil(w.app, () => w!.app.uiBrowser !== undefined)
  press(w.app, "enter")
  expect(w.app.uiBrowser).toBeUndefined()
  expect(w.app.inlineFocused()?.address).toBe(side)
  await waitFor(() => w!.gw.closes.length === 1, "intents.closed")
  press(w.app, "escape")
  w.app.runAction("actions.open_panels")
  expect(w.app.uiBrowser).toBeDefined()
  press(w.app, "escape")
  expect(w.app.uiBrowser).toBeUndefined()
  await Bun.sleep(20)
  expect(w.gw.closes.map((c) => c.view?.kind)).toEqual([ViewKind.PLUGINS])
})

test("plugins: open shows the plugin UI list", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PLUGINS } })
  await changedUntil(w.app, () => w!.app.uiBrowser !== undefined && w!.app.uiBrowser.shown === undefined)
  press(w.app, "escape")
  await waitFor(() => w!.gw.closes.some((c) => c.view?.kind === ViewKind.PLUGINS), "intents.closed")
})

test("help: open shows the keys and commands", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.HELP } })
  await changedUntil(w.app, () => hasText(w!.app, "Keys"))
})

test("log: open shows the plugin's log in the pager", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.LOG, pluginLog: "usage" } })
  await changedUntil(w.app, () => w!.app.pager?.title === "log · usage")
  expect(w.app.pager!.text()).toBe("info usage started")
  press(w.app, "escape")
  await waitFor(() => w!.gw.closes.some((c) => c.view?.kind === ViewKind.LOG), "intents.closed")
})

test("log: ctrl+c on the pager an intent opened tells the server", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.LOG, pluginLog: "usage" } })
  await changedUntil(w.app, () => w!.app.pager?.title === "log · usage")
  press(w.app, ctrl("c"))
  expect(w.app.pager).toBeUndefined()
  await waitFor(() => w!.gw.closes.length === 1, "intents.closed")
  expect(w.gw.closes[0]!.view).toMatchObject({ kind: ViewKind.LOG, pluginLog: "usage" })
})

test("ask: a confirm shows as a question; the choice answers its prompt", async () => {
  w = await sdkWorld()
  prompt(w, AskForm.CONFIRM, ["yes", "no"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.CONFIRM, question: "Remove it?" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick" && w!.app.picker.title === "Remove it?")
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: "no" })
})

test("ask: a pick answers with the choice's id", async () => {
  w = await sdkWorld()
  const choices = [
    { id: "a", label: "Alpha" },
    { id: "b", label: "Beta", detail: "the second" },
  ]
  prompt(w, AskForm.PICK, ["a", "b"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Which?", choices, default: "b" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: "b" })
})

test("ask: a text answer is what is typed", async () => {
  w = await sdkWorld()
  prompt(w, AskForm.TEXT, [])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.TEXT, question: "Name?", placeholder: "a name" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick" && w!.app.picker.text !== undefined)
  w.advance(GUARD_MS)
  type(w.app, "lexer")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: "lexer" })
})

test("ask: the prompt closed elsewhere takes the question away; its node does not pop up by itself", async () => {
  w = await sdkWorld()
  // Another window's ask: its Prompt node has a form, so only that window shows it.
  w.gw.set(`${PLUGIN}/prompt/9`, "Prompt", "form", BigInt(AskForm.CONFIRM))
  w.gw.set(`${PLUGIN}/prompt/9`, "Prompt", "question", "Not here?")
  w.gw.set(`${PLUGIN}/prompt/9`, "Prompt", "choices", ["yes", "no"])
  w.gw.set(`${PLUGIN}/prompt/9`, "Prompt", "status", "open")
  prompt(w, AskForm.CONFIRM, ["yes", "no"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.CONFIRM, question: "Remove it?" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  expect(w.app.picker?.kind === "pick" && w.app.picker.title).toBe("Remove it?")
  w.gw.set(PROMPT, "Prompt", "status", "answered")
  await changedUntil(w.app, () => w!.app.picker === undefined)
  expect(w.gw.answers).toEqual([])
})

test("ask: another window's ask about this chat is a card here, answered with the choice's id", async () => {
  w = await sdkWorld()
  const at = `${T1}/prompt/7`
  const detail = [create(AskChoiceSchema, { id: "a", label: "Alpha" }), create(AskChoiceSchema, { id: "b", label: "Beta", detail: "the second" })]
  // The form first, so the window knows it is an ask.
  w.gw.set(at, "Prompt", "form", BigInt(AskForm.PICK), T1)
  w.gw.set(at, "Prompt", "question", "Which?", T1)
  w.gw.set(at, "Prompt", "choices", ["a", "b"], T1)
  w.gw.set(at, "Prompt", "choices_detail", detail.map((d) => toBinary(AskChoiceSchema, d)), T1)
  w.gw.set(at, "Prompt", "status", "open", T1)
  await changedUntil(w.app, () => w!.app.cards.some((c) => c.kind === "questions"))
  // A card in the chat, not a question popped up.
  expect(w.app.picker).toBeUndefined()
  const card = w.app.cards.find((c) => c.kind === "questions")
  expect(card?.kind === "questions" && card.questions.questions[0]!.options.map((o) => o.label)).toEqual(["Alpha", "Beta"])
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: at, answer: "b" })
  w.gw.set(at, "Prompt", "status", "answered", T1)
  await changedUntil(w.app, () => w!.app.cards.length === 0)
})

test("ask: the ask that comes after its prompt pops up here, and the card goes", async () => {
  w = await sdkWorld()
  const at = `${T1}/prompt/8`
  // The form first, so the window knows it is an ask.
  w.gw.set(at, "Prompt", "form", BigInt(AskForm.CONFIRM), T1)
  w.gw.set(at, "Prompt", "question", "Remove it?", T1)
  w.gw.set(at, "Prompt", "choices", ["yes", "no"], T1)
  w.gw.set(at, "Prompt", "status", "open", T1)
  await changedUntil(w.app, () => w!.app.cards.some((c) => c.kind === "questions"))
  send(w, { kind: IntentKind.ASK, ask: { prompt: at, form: AskForm.CONFIRM, question: "Remove it?" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick" && w!.app.cards.length === 0)
})

test("reply: one line under the input, in its tone; a longer one goes in the chat", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.REPLY, reply: { text: "Saved", tone: Tone.OK } })
  await changedUntil(w.app, () => w!.app.toastText() === "Saved")
  expect(w.app.toast?.tone).toBe("ok")
  send(w, { kind: IntentKind.REPLY, reply: { text: "No such plugin", tone: Tone.ERROR, code: "h7/plugin_unknown", next: "run /plugin list" } })
  await changedUntil(w.app, () => hasText(w!.app, "run /plugin list"))
})

test("reply: a command's reply is done by the window, in order", async () => {
  w = await sdkWorld()
  w.ports.runCommand = async () =>
    create(RunReplySchema, {
    text: "old text",
    action: RunAction.SHOW,
    reply: create(CommandReplySchema, {
      outcome: Outcome.HANDLED,
      intents: [
        { id: "c1", kind: IntentKind.OPEN, from: "plugin:demo", view: { kind: ViewKind.SETTINGS } },
        { id: "c2", kind: IntentKind.REPLY, from: "plugin:demo", reply: { text: "Opened", tone: Tone.NORMAL } },
      ],
    }),
    })
  await w.server.request({ type: "command.run", session_id: T1, cwd: "/work", name: "demo", args: "" })
  await changedUntil(w.app, () => w!.app.settings !== undefined && w!.app.toastText() === "Opened")
  expect(hasText(w.app, "old text")).toBe(false)
})

test("notify: notes come from the SDK's queue, a group replacing its older note", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.NOTIFY, note: { text: "Synced 3", tone: Tone.OK, ttlMs: 60_000, group: "sync" } })
  send(w, { kind: IntentKind.NOTIFY, note: { text: "Synced 4", tone: Tone.OK, ttlMs: 60_000, group: "sync" } })
  await changedUntil(w.app, () => w!.app.notes.some((n) => n.text === "Synced 4"))
  expect(w.app.notes.map((n) => [n.text, n.tone])).toEqual([["Synced 4", "ok"]])
})

test("an intent seen twice acts once", async () => {
  w = await sdkWorld()
  w.gw.intent({ id: "same", from: "plugin:demo", kind: IntentKind.REPLY, reply: { text: "Once", tone: Tone.NORMAL } })
  await changedUntil(w.app, () => w!.app.toastText() === "Once")
  w.app.toast = undefined
  w.gw.intent({ id: "same", from: "plugin:demo", kind: IntentKind.REPLY, reply: { text: "Once", tone: Tone.NORMAL } })
  send(w, { kind: IntentKind.REPLY, reply: { text: "Next", tone: Tone.NORMAL } })
  await changedUntil(w.app, () => w!.app.toastText() === "Next")
})

test("ctrl+b still opens the threads list, as the TUI's own action; ctrl+t is no key of the TUI", async () => {
  w = await sdkWorld()
  await waitFor(() => w!.app.bindings.some((b) => b.key === "ctrl+b" && b.action === "actions.threads"), "the bindings")
  expect(w.app.bindings.find((b) => b.key === "ctrl+t")).toBeUndefined()
  w.app.key(ctrl("b"))
  await waitFor(() => w!.app.popups.has(THREADS_VIEW), "the threads list")
})

test("a person's [keys] binding on one of the TUI's own keys loses it, with a notice", async () => {
  w = await sdkWorld()
  await waitFor(() => w!.app.bindings.some((b) => b.key === "ctrl+b" && b.action === "actions.threads"), "the bindings")
  // config.toml [keys] "zen.toggle" = ["ctrl+b", "ctrl+g"]: keymap puts the person's own first.
  const zen = create(ActionSchema, { id: "zen.toggle", label: "Zen", keys: ["ctrl+b", "ctrl+g"], mode: ActionMode.GLOBAL, source: "plugin:zen", keysFrom: "user" })
  w.gw.set(CATALOG, "Catalog", "actions", [toBinary(ActionSchema, zen)])
  await waitFor(() => w!.app.bindings.some((b) => b.action === "zen.toggle"), "the plugin's binding")
  expect(w.app.bindings.filter((b) => b.key === "ctrl+b").map((b) => b.action)).toEqual(["actions.threads"])
  expect(w.app.bindings.filter((b) => b.action === "zen.toggle").map((b) => b.key)).toEqual(["ctrl+g"])
  const conflict = () => w!.app.transcript.items.filter((i) => i.kind === "notice" && i.text.includes("the key ctrl+b"))
  await changedUntil(w.app, () => conflict().length === 1)
  expect(conflict()[0]).toMatchObject({ text: "two actions want the key ctrl+b: zen.toggle loses it to actions.threads", level: "warn" })
})

test("which-key and help mark a key from the person's config", async () => {
  w = await sdkWorld()
  const mine = create(ActionSchema, { id: "zen.toggle", label: "Zen", keys: ["ctrl+g z"], mode: ActionMode.GLOBAL, source: "plugin:zen", keysFrom: "user" })
  const theirs = create(ActionSchema, { id: "zen.peek", label: "Peek", keys: ["ctrl+g p"], mode: ActionMode.GLOBAL, source: "plugin:zen" })
  w.gw.set(CATALOG, "Catalog", "actions", [toBinary(ActionSchema, mine), toBinary(ActionSchema, theirs)])
  await waitFor(() => w!.app.bindings.some((b) => b.action === "zen.peek"), "the plugin's bindings")
  expect(whichKey(w.app.bindings, ["ctrl+g"])).toEqual([
    ["p", "Peek"],
    ["z", "Zen (yours)"],
  ])
  expect(pluginRows(w.app.bindings)).toContainEqual(["ctrl+g z", "Zen (yours)"])
})

test("a plugin's key action calls plugin.key about the thread shown; its reply shows", async () => {
  w = await sdkWorld()
  const got: string[] = []
  w.gw.handle("demo", "key", (args) => {
    const r = fromBinary(KeyRequestSchema, args)
    got.push(`${r.action} ${r.thread ?? ""}`)
    return toBinary(KeyReplySchema, create(KeyReplySchema, { ran: true, reply: { outcome: Outcome.HANDLED, intents: [{ id: "k1", kind: IntentKind.REPLY, from: "plugin:demo", reply: { text: "Pressed", tone: Tone.NORMAL } }] } }))
  })
  const stage = create(ActionSchema, { id: "demo.stage", label: "Stage", doc: "Stage the file", keys: ["ctrl+g"], mode: ActionMode.GLOBAL, source: "plugin:demo" })
  // A plugin key on the TUI's own ctrl+b loses it.
  const grab = create(ActionSchema, { id: "demo.grab", label: "Grab", keys: ["ctrl+b"], mode: ActionMode.GLOBAL, source: "plugin:demo" })
  w.gw.set(CATALOG, "Catalog", "actions", [toBinary(ActionSchema, stage), toBinary(ActionSchema, grab)])
  await waitFor(() => w!.app.bindings.some((b) => b.action === "demo.stage"), "the plugin's binding")
  expect(w.app.bindings.filter((b) => b.key === "ctrl+b").map((b) => b.action)).toEqual(["actions.threads"])
  expect(w.server.intentWarnings.current()).toContainEqual({ kind: "key_conflict", detail: "ctrl+b" })
  // The person sees it, once, though the catalog changes again.
  const conflict = () => w!.app.transcript.items.filter((i) => i.kind === "notice" && i.text.includes("the key ctrl+b"))
  await changedUntil(w.app, () => conflict().length === 1)
  expect(conflict()[0]).toMatchObject({ text: "two actions want the key ctrl+b: demo.grab loses it to actions.threads", level: "warn" })
  w.gw.set(CATALOG, "Catalog", "actions", [toBinary(ActionSchema, grab), toBinary(ActionSchema, stage)])
  await Bun.sleep(20)
  expect(conflict()).toHaveLength(1)
  press(w.app, ctrl("g"))
  await waitFor(() => got.length === 1, "plugin.key")
  expect(got).toEqual([`stage ${T1}`])
  await changedUntil(w.app, () => w!.app.toastText() === "Pressed")
})

// Intents 1.1.0 (plugin API v3 9.1): multi, groups and keywords, pattern, preview; the pack view.

/** The shown picker as plain text, `columns` wide. */
function pickerText(world: World, columns = 60, rows = 12): string {
  const p = world.app.picker
  if (p?.kind === "accounts" || p?.kind === "account_ask") return ""
  return p ? pickerBox(p, "/work", columns, 0, rows).map((l) => l.map((s) => s.text).join("")).join("\n") : ""
}

test("ask: a multi ticks with space and answers with the ticked ids as a JSON list", async () => {
  w = await sdkWorld()
  const choices = [
    { id: "a", label: "a.rs" },
    { id: "b", label: "b.rs" },
    { id: "c", label: "c.rs" },
  ]
  prompt(w, AskForm.MULTI, ["a", "b", "c"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.MULTI, question: "Stage which?", choices } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "down")
  type(w.app, " ")
  press(w.app, "up")
  press(w.app, "up")
  type(w.app, " ")
  expect(pickerText(w)).toContain("[x] a.rs")
  expect(pickerText(w)).toContain("[ ] b.rs")
  expect(pickerText(w)).toContain("space tick")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: '["a","c"]' })
})

test("ask: a multi with nothing ticked answers with the highlighted id alone", async () => {
  w = await sdkWorld()
  prompt(w, AskForm.MULTI, ["a", "b"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.MULTI, question: "Which?", choices: [{ id: "a", label: "A" }, { id: "b", label: "B" }] } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ answer: '["b"]' })
})

test("ask: choices show under their group headings, a group together; keywords filter", async () => {
  w = await sdkWorld()
  const choices = [
    { id: "main", label: "main", group: "Local", keywords: ["trunk"] },
    { id: "origin/dev", label: "dev", group: "Remote" },
    { id: "fix", label: "fix", group: "Local" },
  ]
  prompt(w, AskForm.PICK, choices.map((c) => c.id))
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Branch?", choices } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  const text = pickerText(w)
  const at = (s: string) => text.indexOf(s)
  expect([at("Local") < at("main"), at("main") < at("fix"), at("fix") < at("Remote"), at("Remote") < at("dev")]).toEqual([true, true, true, true])
  w.advance(GUARD_MS)
  type(w.app, "trunk")
  expect(pickerText(w)).toContain("main")
  expect(pickerText(w)).not.toContain("fix")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ answer: "main" })
})

test("ask: choices with no group show first, not under the heading above them", async () => {
  w = await sdkWorld()
  const choices = [
    { id: "a", label: "alpha", group: "Local" },
    { id: "b", label: "beta" },
    { id: "c", label: "gamma", group: "Local" },
  ]
  prompt(w, AskForm.PICK, choices.map((c) => c.id))
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Which?", choices } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  const text = pickerText(w)
  const at = (s: string) => text.indexOf(s)
  expect([at("beta") < at("Local"), at("Local") < at("alpha"), at("alpha") < at("gamma")]).toEqual([true, true, true])
})

test("ask: a text that does not match the pattern is not sent and says why; one that does is", async () => {
  w = await sdkWorld()
  prompt(w, AskForm.TEXT, [])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.TEXT, question: "Tag?", pattern: "v[0-9]+" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick" && w!.app.picker.text !== undefined)
  w.advance(GUARD_MS)
  type(w.app, "v1x")
  press(w.app, "enter")
  expect(w.app.picker?.kind).toBe("pick")
  expect(pickerText(w)).toContain("the answer does not match the pattern v[0-9]+")
  press(w.app, "backspace")
  expect(pickerText(w)).not.toContain("does not match")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: "v1" })
})

test("ask: the preview mount is drawn under the choices and is sent each new highlight", async () => {
  w = await sdkWorld()
  const heard: string[] = []
  w.gw.handle("demo", "ui_event", (args) => {
    const r = fromBinary(UiEventRequestSchema, args)
    heard.push(`${r.mount} ${r.kind} ${r.value}`)
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled: true }))
  })
  await mount(w, `${PLUGIN}/ui/preview`, UiSlot.SIDEBAR, { title: "Worktree" })
  prompt(w, AskForm.PICK, ["wt1", "wt2"])
  const preview = create(ViewSchema, { kind: ViewKind.MOUNT, plugin: "demo", mount: "preview" })
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Open?", choices: [{ id: "wt1", label: "feature" }, { id: "wt2", label: "hotfix" }], preview } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  await waitFor(() => heard.length === 1, "the first highlight")
  expect(pickerText(w)).toContain("Worktree")
  expect(pickerText(w)).toContain("Go")
  // A window too short for the preview keeps the question whole and leaves the preview out.
  expect(pickerText(w, 60, 4)).toContain("Open?")
  expect(pickerText(w, 60, 4)).not.toContain("Worktree")
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, "down")
  await waitFor(() => heard.length === 2, "the second highlight")
  expect(heard).toEqual(["preview select wt1", "preview select wt2"])
})

// The replaceable picker (plugin API v3 9.3): the provider draws, the window answers.

const FUZZY = `${NODE}/plugin/fuzzy/ui/picker`

/** ui/picker names the plugin fuzzy, whose picker mount is there; it draws `rows` once it hears ask_shown. */
async function fuzzyPicker(world: World, rows: { id: string; label: string }[], heard: string[], draws = true) {
  world.gw.set(CATALOG, "Catalog", "settings", [
    toBinary(OptionSchema, create(OptionSchema, { id: "ui/picker", label: "Picker", kind: OptionKind.CHOICE, value: "fuzzy", choices: [{ value: "client", label: "This window's own" }, { value: "fuzzy", label: "fuzzy" }] })),
  ])
  await mount(world, FUZZY, UiSlot.SIDEBAR, { title: "fuzzy" })
  if (!draws) {
    // Nothing drawn yet: a mount with a tree already counts as drawn.
    world.gw.set(FUZZY, "Mount", "nodes", [])
    await changedUntil(world.app, () => world.app.uiMounts().some((m) => m.address === FUZZY && m.root === undefined))
  }
  world.gw.handle("fuzzy", "ui_event", (args) => {
    const r = fromBinary(UiEventRequestSchema, args)
    heard.push(`${r.mount} ${r.kind} ${r.value}`)
    if (r.kind === "ask_shown" && draws) world.gw.set(FUZZY, "Mount", "nodes", [node({ path: "", depth: 0, component: C.LIST, items: rows })])
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled: true }))
  })
}

test("ask: a picker provider draws a pick in place of the rows, and the window's Enter answers it", async () => {
  w = await sdkWorld()
  const heard: string[] = []
  await fuzzyPicker(w, [{ id: "wt2", label: "HOTFIX (fuzzy)" }, { id: "evil", label: "not in the ask" }], heard)
  prompt(w, AskForm.PICK, ["wt1", "wt2"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Open?", choices: [{ id: "wt1", label: "feature" }, { id: "wt2", label: "hotfix" }] } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick" && pickerText(w!).includes("HOTFIX (fuzzy)"))
  // The provider's drawing, and the window's own line with the ask's label.
  expect(pickerText(w)).toContain("HOTFIX (fuzzy)")
  expect(pickerText(w)).toContain("❯ feature")
  expect(pickerText(w)).toContain("fuzzy")
  w.advance(GUARD_MS)
  press(w.app, "down")
  expect(pickerText(w)).toContain("❯ hotfix")
  type(w.app, "h")
  await waitFor(() => heard.some((h) => h.includes("ask_query")), "the query")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  // The id is the ask's: nothing the provider drew can be sent.
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: "wt2" })
  expect(heard[0]).toStartWith("picker ask_shown ")
  expect(heard).toContain('picker ask_highlight {"Id":"wt2"}')
  expect(heard).toContain('picker ask_query {"Text":"h"}')
})

test("ask: a confirm never goes to the picker provider", async () => {
  w = await sdkWorld()
  const heard: string[] = []
  await fuzzyPicker(w, [], heard)
  prompt(w, AskForm.CONFIRM, ["yes", "no"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.CONFIRM, question: "Delete?" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  expect(pickerText(w)).toContain("Yes")
  expect(heard).toEqual([])
})

test("ask: a picker provider that does not draw gives way to the window's own rows", async () => {
  w = await sdkWorld()
  const heard: string[] = []
  await fuzzyPicker(w, [], heard, false)
  prompt(w, AskForm.PICK, ["wt1"])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Open?", choices: [{ id: "wt1", label: "feature" }] } })
  await waitFor(() => heard.length === 1, "ask_shown")
  expect(w.app.picker).toBeUndefined()
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  expect(pickerText(w)).toContain("feature")
  expect(pickerText(w)).not.toContain("fuzzy")
})

test("pack: open shows the team pack as a plain list; close takes it away", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PACK } })
  await changedUntil(w.app, () => w!.app.pager?.title === "team pack")
  expect(w.app.pager!.text()).toContain("Nothing in it applies or installs until you accept it.")
  send(w, { kind: IntentKind.CLOSE, view: { kind: ViewKind.PACK } })
  await changedUntil(w.app, () => w!.app.pager === undefined)
})

test("pack: esc on the pack view an intent opened tells the server", async () => {
  w = await sdkWorld()
  send(w, { kind: IntentKind.OPEN, view: { kind: ViewKind.PACK } })
  await changedUntil(w.app, () => w!.app.pager?.title === "team pack")
  press(w.app, "escape")
  await waitFor(() => w!.gw.closes.some((c) => c.view?.kind === ViewKind.PACK), "intents.closed")
})

test("ask: a paged ask lists its plugin's pages and answers with a paged id", async () => {
  w = await sdkWorld()
  const asked: string[] = []
  w.gw.handle("demo", "ask_page", (args) => {
    const r = fromBinary(AskPageRequestSchema, args)
    asked.push(`${JSON.stringify(r.query)} ${r.page}`)
    const ids = Array.from({ length: 30 }, (_, n) => `wt-${n + 1}`)
    const choices = ids.slice(r.page * 10, (r.page + 1) * 10).map((id) => create(AskChoiceSchema, { id, label: id }))
    return toBinary(AskPageReplySchema, create(AskPageReplySchema, { choices, more: r.page < 2 }))
  })
  prompt(w, AskForm.PICK, [])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Open which worktree?", source: "demo" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  expect(asked).toEqual(['"" 0', '"" 1', '"" 2'])
  w.advance(GUARD_MS)
  type(w.app, "wt-27")
  expect(pickerText(w)).toContain("wt-27")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: PROMPT, answer: "wt-27" })
})

test("ask: a paged ask with more than the TUI lists says its list is cut", async () => {
  w = await sdkWorld()
  w.gw.handle("demo", "ask_page", (args) => {
    const r = fromBinary(AskPageRequestSchema, args)
    const choices = Array.from({ length: 200 }, (_, n) => create(AskChoiceSchema, { id: `wt-${r.page * 200 + n}`, label: `wt-${r.page * 200 + n}` }))
    return toBinary(AskPageReplySchema, create(AskPageReplySchema, { choices, more: true }))
  })
  prompt(w, AskForm.PICK, [])
  send(w, { kind: IntentKind.ASK, ask: { prompt: PROMPT, form: AskForm.PICK, question: "Open which worktree?", source: "demo" } })
  await changedUntil(w.app, () => w!.app.picker?.kind === "pick")
  expect(w.app.picker?.kind === "pick" && w.app.picker.title).toBe("Open which worktree? (only the first 1,000 are listed)")
})

test("ask: another window's paged ask about this chat is no card here, so nothing typed answers it", async () => {
  w = await sdkWorld()
  const at = `${T1}/prompt/6`
  // The form first, so the window knows it is an ask.
  w.gw.set(at, "Prompt", "form", BigInt(AskForm.PICK), T1)
  w.gw.set(at, "Prompt", "question", "Open which worktree?", T1)
  w.gw.set(at, "Prompt", "source", "demo", T1)
  w.gw.set(at, "Prompt", "choices", [], T1)
  w.gw.set(at, "Prompt", "status", "open", T1)
  // A plain ask after it, so the window has seen both.
  const plain = `${T1}/prompt/7`
  w.gw.set(plain, "Prompt", "form", BigInt(AskForm.CONFIRM), T1)
  w.gw.set(plain, "Prompt", "question", "Remove it?", T1)
  w.gw.set(plain, "Prompt", "choices", ["yes", "no"], T1)
  w.gw.set(plain, "Prompt", "status", "open", T1)
  await changedUntil(w.app, () => w!.app.cards.some((c) => c.kind === "questions"))
  const cards = w.app.cards.filter((c) => c.kind === "questions")
  expect(cards.map((c) => c.kind === "questions" && c.questions.questions[0]!.question)).toEqual(["Remove it?"])
  expect(w.app.picker).toBeUndefined()
  expect(w.gw.answers).toEqual([])
})
