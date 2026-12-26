// A chosen subset of the App suite (spec 17 step 4, spec 18), re-pointed
// from the 0.5 MockServer to SdkServer over FakeGateway. The rest of the
// App suite still runs on the mock; its move is owed (Plan 12 owner
// question 4).

import { afterEach, expect, test } from "bun:test"

import { GUARD_MS } from "../src/state/app"
import { hasText, press, type, waitFor } from "./helpers"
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
