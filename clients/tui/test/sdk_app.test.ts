// A chosen subset of the App suite (spec 17 step 4, spec 18), re-pointed
// from the 0.5 MockServer to SdkServer over FakeGateway. The rest of the
// App suite still runs on the mock; its move is owed (Plan 12 owner
// question 4).

import { afterEach, expect, test } from "bun:test"

import { create, toBinary } from "@bufbuild/protobuf"
import { CommandSchema, OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"

import { char } from "../src/input/key"
import { GUARD_MS } from "../src/state/app"
import { changedUntil, hasText, press, type, waitFor } from "./helpers"
import { say, sdkWorld, T1 } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof sdkWorld>> | undefined
afterEach(() => {
  w?.close()
  w = undefined
})

test("open: the chat opens on the thread and shows what its log says", async () => {
  w = await sdkWorld()
  expect(w.app.session?.session_id).toBe(T1)
  say(w.gw, { kind: "text", text: "hello from the thread" })
  await waitFor(() => hasText(w!.app, "hello from the thread"), "the transcript")
})

test("send: typing and enter is thread.send", async () => {
  w = await sdkWorld()
  type(w.app, "hi there")
  press(w.app, "enter")
  await waitFor(() => w!.calls.includes("send hi there"), "the send")
})

test("approve: an approval card answered with y is thread.approve allow", async () => {
  w = await sdkWorld()
  say(w.gw, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } })
  await waitFor(() => w!.app.cards.length > 0, "the approval")
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "y" })
  await waitFor(() => w!.calls.includes("approve r1 allow"), "the approve")
  expect(w.app.cards).toEqual([])
})

test("prompt: a Prompt node is a pick, and choosing answers it through the gateway", async () => {
  w = await sdkWorld()
  const p = `${T1}/prompt/1`
  w.gw.set(p, "Prompt", "question", "Deploy?", T1)
  w.gw.set(p, "Prompt", "choices", ["yes", "no"], T1)
  w.gw.set(p, "Prompt", "status", "open", T1)
  await waitFor(() => w!.app.picker?.kind === "pick", "the pick")
  w.advance(GUARD_MS)
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length === 1, "the answer")
  expect(w.gw.answers[0]).toMatchObject({ prompt: p, answer: "yes" })
})

test("catalog: the / menu is the catalog's commands, and an effort pick is catalog.select", async () => {
  w = await sdkWorld()
  const catalog = "h7://you/laptop/catalog/main"
  const model = `${catalog}/provider/claude/model/opus`
  const effort = { id: "effort", label: "Effort", help: "", kind: OptionKind.CHOICE, choices: ["low", "high"].map((v) => ({ value: v, label: v, help: "" })), default: "low", enabled: true, source: "builtin" }
  w.gw.set(catalog, "Catalog", "commands", [toBinary(CommandSchema, create(CommandSchema, { name: "plan", description: "Make a plan", source: "builtin" }))])
  w.gw.set(`${catalog}/provider/claude`, "Provider", "enabled", true)
  w.gw.set(model, "Model", "label", "Opus")
  w.gw.set(model, "Model", "options", [toBinary(OptionSchema, create(OptionSchema, effort))])
  w.gw.set(`${T1}/selection/current`, "Selection", "provider", "claude", T1)
  w.gw.set(`${T1}/selection/current`, "Selection", "model", "opus", T1)
  await changedUntil(w.app, () => w!.app.selectionLabels().model === "Opus" && w!.app.commandList().length === 1)
  type(w.app, "/")
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["plan"])
  w.app.composer.clear()
  press(w.app, char("e", { alt: true }))
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.calls.filter((c) => c.startsWith("select"))).toEqual([`select ${T1} {"thread":"${T1}","options":{"effort":"high"}}`])
})

/** The thread's prompt `n`, open, asking `question` with `choices`. */
function prompt(n: number, question: string, choices: string[]): string {
  const p = `${T1}/prompt/${n}`
  w!.gw.set(p, "Prompt", "question", question, T1)
  w!.gw.set(p, "Prompt", "choices", choices, T1)
  w!.gw.set(p, "Prompt", "status", "open", T1)
  return p
}

/** The answers the app sends (`ui.reply`), each as the request's promise, to wait on. */
function replies(): Promise<unknown>[] {
  const sent: Promise<unknown>[] = []
  const server = w!.server
  const request = server.request.bind(server)
  server.request = ((r: Parameters<typeof request>[0]) => {
    const p = request(r)
    if (r.type === "ui.reply") sent.push(p)
    return p
  }) as typeof server.request
  return sent
}

const shown = () => (w!.app.picker?.kind === "pick" ? w!.app.picker.uiId : undefined)

test("prompt: a second prompt waits until the first is answered", async () => {
  w = await sdkWorld()
  const sent = replies()
  const first = prompt(1, "Deploy?", ["yes", "no"])
  await changedUntil(w.app, () => shown() === first)
  const second = prompt(2, "Tag it?", ["yes", "no"])
  await changedUntil(w.app, () => w!.app.picks.length === 1)
  expect(shown()).toBe(first)
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(shown()).toBe(second)
  await sent[0]
  expect(w.gw.answers.map((a) => a.prompt)).toEqual([first])
})

test("prompt: a prompt answered in another window closes here", async () => {
  w = await sdkWorld()
  const p = prompt(1, "Deploy?", ["yes", "no"])
  await changedUntil(w.app, () => shown() === p)
  w.gw.set(p, "Prompt", "status", "answered", T1)
  await changedUntil(w.app, () => w!.app.picker === undefined)
  expect(w.gw.answers).toEqual([])
})

test("prompt: enter inside the guard does not answer", async () => {
  w = await sdkWorld()
  const sent = replies()
  const p = prompt(1, "Deploy?", ["yes", "no"])
  await changedUntil(w.app, () => shown() === p)
  press(w.app, "enter")
  expect(shown()).toBe(p)
  expect(sent).toEqual([])
  w.advance(GUARD_MS)
  press(w.app, "enter")
  expect(shown()).toBeUndefined()
  await sent[0]
  expect(w.gw.answers).toMatchObject([{ prompt: p, answer: "yes" }])
})

test("view: a plugin's View node mounts in the window and unmounts when it goes", async () => {
  w = await sdkWorld()
  const v = "h7://you/laptop/plugin/todo/view/side"
  w.gw.set(v, "View", "body", { surface: { kind: "split", side: "right" }, tree: { t: "text", p: { text: "todo" } } })
  await waitFor(() => w!.app.views.get(v) !== undefined, "the mount")
  w.gw.remove(v, "View")
  await waitFor(() => w!.app.views.get(v) === undefined, "the unmount")
})

test("reconnect: a drop keeps the transcript and live entries resume", async () => {
  w = await sdkWorld()
  say(w.gw, { kind: "text", text: "before the drop" })
  await waitFor(() => hasText(w!.app, "before the drop"), "the first entry")
  // The redial (5 to 20 ms) can beat a poll of server.up: wait on the signals.
  const seen: string[] = []
  w.server.onLost(() => seen.push("lost"))
  w.server.onBack(() => seen.push("back"))
  await w.gw.drop()
  await waitFor(() => seen.includes("back"), "the reconnect")
  expect(seen).toEqual(["lost", "back"])
  say(w.gw, { kind: "text", text: "after the drop" })
  await waitFor(() => hasText(w!.app, "after the drop"), "the live entry")
  expect(hasText(w.app, "before the drop")).toBe(true)
})
