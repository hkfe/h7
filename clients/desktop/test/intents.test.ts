// What the server and the plugins ask of this window (contract spec 5):
// the page over the SDK's FakeGateway, which sends intents as the gateway
// does. src/connection/sdk/intents.ts, src/state/intents.ts, src/ui/notes.tsx.

import { afterEach, expect, test } from "bun:test"
import { create } from "@bufbuild/protobuf"
import { type FakeGateway } from "@h7/client/testing"
import { AskForm, IntentKind, Outcome, Tone, ViewKind } from "@h7/client"
import { CommandReplySchema } from "@h7/client/pb/h7/svc/intents_pb"
import { UiComponent as C, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { mount, node } from "../dev/plugin_demo"
import { VIEW_WAIT_MS } from "../src/connection/sdk/intents"
import { portsOver } from "../src/connection/sdk/ports"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { T1 } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof openSdkWindow>>
afterEach(() => w.end())

let n = 0
type Sent = Parameters<FakeGateway["intent"]>[0]
const send = (intent: Sent) => w.gw.intent({ id: `plugin/${++n}`, from: "plugin:demo", ...intent })
const panel = { kind: ViewKind.MOUNT, plugin: "demo", mount: "status" }
const draws = (text = "all is well") => mount(w.gw, "status", { slot: UiSlot.SCREEN, title: "Status", tree: node(C.TEXT, { text }) })
const window_ = async (open: number | undefined = 1) => (w = await openSdkWindow(new Clock(), ["one", "two"], open))
const notices = () => (w.app.session.page?.transcript.items ?? []).flatMap((item) => (item.kind === "notice" ? [item.text] : []))
/** Until what was sent before it has come. */
const settled = () => Bun.sleep(20)

test("a plugin opens its panel for the user, and hears once that they closed it", async () => {
  await window_()
  draws()
  send({ kind: IntentKind.OPEN, view: panel })
  await waitFor(() => w.text(".ui-page").includes("all is well"), "the panel")
  // Opened again it stays as it is.
  send({ kind: IntentKind.FOCUS, view: panel })
  await settled()
  expect(w.all(".ui-page")).toHaveLength(1)
  w.press("Escape")
  // The thread, not the list of panels: it was not opened from there.
  expect(w.has(".ui-page")).toBe(false)
  expect(w.has(".transcript")).toBe(true)
  await waitFor(() => w.gw.closes.length > 0, "the plugin told")
  await settled()
  expect(w.gw.closes.map(({ view }) => [view?.plugin, view?.mount])).toEqual([["demo", "status"]])
  send({ kind: IntentKind.OPEN, view: panel })
  await waitFor(() => w.has(".ui-page"), "the panel again")
})

test("a panel its plugin closes or takes away is not told as closed by the user", async () => {
  await window_()
  draws()
  send({ kind: IntentKind.OPEN, view: panel })
  await waitFor(() => w.has(".ui-page"), "the panel")
  send({ kind: IntentKind.CLOSE, view: panel })
  await waitFor(() => !w.has(".ui-page"), "it closed")
  send({ kind: IntentKind.OPEN, view: panel })
  await waitFor(() => w.has(".ui-page"), "the panel again")
  w.gw.remove(w.app.pluginUi.page!, "Mount")
  await waitFor(() => !w.has(".ui-page"), "it gone")
  await settled()
  expect(w.gw.closes).toEqual([])
})

test("a panel that comes after the intent opens once it is there; one that never comes is said", async () => {
  await window_()
  send({ kind: IntentKind.OPEN, view: panel })
  await settled()
  expect(w.has(".ui-page")).toBe(false)
  draws()
  await waitFor(() => w.has(".ui-page"), "the panel")
  // Closed while it waits, it does not open.
  const late = { ...panel, mount: "late" }
  send({ kind: IntentKind.OPEN, view: late })
  send({ kind: IntentKind.CLOSE, view: late })
  send({ kind: IntentKind.OPEN, view: { ...panel, mount: "never" } })
  await Bun.sleep(VIEW_WAIT_MS)
  await waitFor(() => notices().length > 0, "the words")
  expect(notices()).toEqual(["Could not open never of the plugin demo: it is not there"])
}, 10_000)

test("what the user writes keeps the keys when a panel opens", async () => {
  await window_()
  draws()
  w.get("textarea.composer-text").focus()
  w.app.composer.type("half a thou")
  send({ kind: IntentKind.OPEN, view: panel })
  await waitFor(() => w.has(".ui-page"), "the panel")
  expect(w.focused().matches("textarea")).toBe(true)
})

test("settings, the keys, the panels and another thread open, and close", async () => {
  await window_()
  const opens = async (view: NonNullable<Sent["view"]>, shows: () => boolean) => {
    send({ kind: IntentKind.OPEN, view })
    await waitFor(shows, `view ${view.kind}`)
    send({ kind: IntentKind.CLOSE, view })
    await waitFor(() => !shows(), `view ${view.kind} closed`)
  }
  await opens({ kind: ViewKind.SETTINGS }, () => w.has(".settings"))
  await opens({ kind: ViewKind.HELP }, () => w.has(".shortcuts"))
  await opens({ kind: ViewKind.PLUGINS }, () => w.has(".ui-entries"))
  await opens({ kind: ViewKind.THREAD, thread: w.threads[1]! }, () => w.app.session.info?.session_id === w.threads[1])
  expect(w.gw.closes).toEqual([])
  send({ kind: IntentKind.OPEN, view: { kind: ViewKind.SETTINGS } })
  await waitFor(() => w.has(".settings"), "the settings")
  w.press("Escape")
  await waitFor(() => w.gw.closes.length === 1, "told")
})

test("a plugin's log opens over the thread, and is read anew each time", async () => {
  await window_()
  let lines = "info started"
  w.ports.runCommand = async ({ name, args }) => {
    if (lines === "") throw new Error("no such plugin")
    return { handled: true, text: `${name} ${args}\n${lines}` }
  }
  const view = { kind: ViewKind.LOG, pluginLog: "demo" }
  send({ kind: IntentKind.OPEN, view })
  await waitFor(() => w.text(".plugin-log").includes("info started"), "the log")
  expect(w.text(".plugin-log")).toStartWith("plugin log demo")
  send({ kind: IntentKind.CLOSE, view })
  await waitFor(() => !w.has(".panel"), "it closed")
  lines = ""
  send({ kind: IntentKind.OPEN, view })
  await waitFor(() => w.text(".panel").includes("Could not read it: no such plugin"), "why not")
  w.press("Escape")
  await waitFor(() => w.gw.closes.length === 1, "told")
})

test("a list that cannot open here says why, and a view this app does not know is declined", async () => {
  await window_()
  send({ kind: IntentKind.OPEN, view: { kind: ViewKind.PICKER, option: "colour" } })
  await waitFor(() => w.app.tells.now !== undefined, "the words")
  expect(w.app.tells.now!.text).toBe("Could not open the list of colour: this chat has none")
  expect(w.gw.declines).toEqual([])
  send({ kind: IntentKind.OPEN, view: { kind: 99 as ViewKind } })
  await waitFor(() => w.gw.declines.length === 1, "declined")
})

test("no plugin opens the list of accounts: only the user changes the account", async () => {
  await window_()
  for (const option of ["account", "accounts", "login"]) {
    send({ kind: IntentKind.OPEN, view: { kind: ViewKind.PICKER, option } })
    await waitFor(() => w.app.tells.now?.text === `Could not open the list of ${option}: this chat has none`, "the words")
    expect(w.app.models.list).toBeUndefined()
  }
})

test("an ask shows in this window, and its answer is the choice's id", async () => {
  await window_()
  const prompt = `${T1}/prompt/ask-1`
  w.gw.set(prompt, "Prompt", "choices", ["a", "b"])
  w.gw.set(prompt, "Prompt", "form", AskForm.PICK as never)
  w.gw.set(prompt, "Prompt", "question", "Which one?")
  w.gw.set(prompt, "Prompt", "status", "open")
  await settled()
  // Only the window the ask went to shows it.
  expect(w.app.asks.prompts).toEqual([])
  send({ kind: IntentKind.ASK, ask: { prompt, form: AskForm.PICK, question: "Which one?", choices: [{ id: "a", label: "The first" }, { id: "b", label: "The second", detail: "slower" }] } })
  await waitFor(() => w.app.asks.prompts.length === 1, "the question")
  expect(w.app.asks.prompts[0]!.options.map(({ label }) => label)).toEqual(["The first", "The second: slower"])
  w.app.asks.answerPrompt(w.app.asks.prompts[0]!, 1)
  await waitFor(() => w.app.asks.prompts.length === 0, "answered")
  expect(w.gw.answers.map(({ answer }) => answer)).toEqual(["b"])
})

test("notes show until they are closed, a newer one of a group in place of the older", async () => {
  await window_()
  const note = (text: string, group?: string) => send({ kind: IntentKind.NOTIFY, note: { text, tone: Tone.WARN, ttlMs: 60_000, ...(group ? { group } : {}) } })
  note("one", "g")
  note("two", "g")
  note("three")
  await waitFor(() => w.all(".note").length === 2, "the notes")
  expect(w.all(".note-text").map((one) => one.textContent)).toEqual(["two", "three"])
  w.get(".note button").click()
  expect(w.all(".note-text").map((one) => one.textContent)).toEqual(["three"])
})

test("a command's reply is said in its thread, and its views open", async () => {
  await window_()
  draws()
  w.ports.runCommand = async () => ({
    handled: true,
    text: "Saved",
    reply: create(CommandReplySchema, {
      outcome: Outcome.HANDLED,
      intents: [
        { id: "r/1", kind: IntentKind.REPLY, from: "plugin:demo", reply: { text: "Saved", tone: Tone.NORMAL } },
        { id: "r/2", kind: IntentKind.OPEN, from: "plugin:demo", view: panel },
      ],
    }),
  })
  await waitFor(() => w.app.pluginUi.mounts().length > 0, "the mount")
  await w.app.link.request({ type: "command.run", session_id: w.threads[0]!, cwd: "/work/demo", name: "demo", args: "" })
  await waitFor(() => w.has(".ui-page"), "the panel")
  // Once, though the reply has it as text too.
  expect(notices()).toEqual(["Saved"])
})

test("a line the server leaves to the agent is not taken as run", async () => {
  await window_()
  const { create: make, toBinary } = await import("@bufbuild/protobuf")
  const { RunReplySchema } = await import("@h7/client/pb/h7/svc/commands_pb")
  const answer = toBinary(RunReplySchema, make(RunReplySchema, { reply: { outcome: Outcome.SEND_TO_AGENT, message: "/gone" } }))
  const ports = portsOver({ call: async () => answer } as never)
  expect(await ports.runCommand({ cwd: "/", name: "gone", args: "" })).toEqual({ handled: false, send: "/gone" })
})
