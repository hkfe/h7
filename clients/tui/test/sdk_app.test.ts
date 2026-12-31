// A chosen subset of the App suite (spec 17 step 4, spec 18), re-pointed
// from the 0.5 MockServer to SdkServer over FakeGateway. The rest of the
// App suite still runs on the mock; its move is owed (Plan 12 owner
// question 4).

import { afterEach, expect, test } from "bun:test"

import { create, toBinary } from "@bufbuild/protobuf"
import { H7Error } from "@h7/client"
import { CommandSchema, OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { GATEWAY_REFUSALS } from "@h7/client/testing"

import { char } from "../src/input/key"
import { GUARD_MS } from "../src/state/app"
import { usageSegment } from "../src/ui/chrome"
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

const T2 = "h7://you/laptop/thread/2"

type World = NonNullable<typeof w>

/** Resolves once `done` holds, checked after each App change: a signal, not a poll. */
function untilApp(app: World["app"], done: () => boolean): Promise<void> {
  return new Promise((resolve) => {
    if (done()) return resolve()
    const stop = app.onChange(() => {
      if (!done()) return
      stop()
      resolve()
    })
  })
}

/** The App's ui.reply requests, as promises the test can await. */
function replies(world: World): Promise<unknown>[] {
  const sent: Promise<unknown>[] = []
  const request = world.server.request.bind(world.server)
  world.server.request = ((r, attached) => {
    const out = request(r, attached)
    if (r.type === "ui.reply") sent.push(out.catch(() => undefined))
    return out
  }) as typeof world.server.request
  return sent
}

/** An open prompt with two choices, once the App shows it as its pick (it shows once its choices come, so they go last). */
async function openPrompt(world: World, address = `${T1}/prompt/1`, thread = T1): Promise<string> {
  world.gw.set(address, "Prompt", "status", "open", thread)
  world.gw.set(address, "Prompt", "question", "Deploy?", thread)
  world.gw.set(address, "Prompt", "choices", ["yes", "no"], thread)
  await untilApp(world.app, () => world.app.picker?.kind === "pick" && world.app.picker.uiId === address)
  return address
}

/** Chooses the pick's first choice and waits for the reply. */
async function choose(world: World): Promise<void> {
  const sent = replies(world)
  world.advance(GUARD_MS)
  press(world.app, "enter")
  await Promise.all(sent)
  expect(sent.length).toBe(1)
}

function notices(world: World): string[] {
  return world.app.transcript.items.flatMap((i) => (i.kind === "notice" ? [i.text] : []))
}

const expired = GATEWAY_REFUSALS.expired

test("prompt: choosing a pick sends one answer_prompt with that choice", async () => {
  w = await sdkWorld()
  const p = await openPrompt(w)
  await choose(w)
  expect(w.gw.answers.map((a) => [a.prompt, a.answer])).toEqual([[p, "yes"]])
})

test("prompt: a default plugin's first-use consent shows as a pick and allow is one answer_prompt", async () => {
  w = await sdkWorld()
  const p = "h7://you/laptop/svc/plugins/prompt/consent-1"
  w.gw.set(p, "Prompt", "status", "open")
  w.gw.set(p, "Prompt", "question", "dispatch, a default plugin, asks for your permission. It may run commands on your machine.")
  w.gw.set(p, "Prompt", "choices", ["allow", "deny"])
  await untilApp(w.app, () => w!.app.picker?.kind === "pick" && w!.app.picker.uiId === p)
  await choose(w)
  expect(w.gw.answers.map((a) => [a.prompt, a.answer])).toEqual([[p, "allow"]])
})

test("prompt: a lost answer shows the server's message and next step once, and the pick closes", async () => {
  w = await sdkWorld()
  const p = await openPrompt(w)
  w.gw.expirePrompt(p)
  const before = notices(w).length
  await choose(w)
  expect(notices(w).slice(before)).toEqual([`${expired.message()}\n${expired.next}`])
  expect(w.app.picker).toBeUndefined()
  expect(w.gw.answers).toEqual([])
  // The server then closes the prompt, as the real gateway does: no second notice, no pick again.
  w.gw.set(p, "Prompt", "status", "timed_out", T1)
  const q = await openPrompt(w, `${T1}/prompt/2`)
  expect(notices(w).slice(before)).toEqual([`${expired.message()}\n${expired.next}`])
  expect(w.app.picker?.kind === "pick" ? w.app.picker.uiId : undefined).toBe(q)
})

test("prompt: a lost answer to another thread's prompt shows the server's message in this window", async () => {
  w = await sdkWorld()
  const p = await openPrompt(w, `${T2}/prompt/1`, T2)
  w.gw.expirePrompt(p)
  const before = notices(w).length
  await choose(w)
  expect(w.app.session?.session_id).toBe(T1)
  expect(notices(w).slice(before)).toEqual([`${expired.message()}\n${expired.next}`])
})

test("prompt: an answer the server refuses with an error shows its words with nothing added", async () => {
  w = await sdkWorld()
  await openPrompt(w)
  const failure = GATEWAY_REFUSALS.noHandler
  w.gw.answerFailure = { code: failure.code, message: failure.message("gateway.answer_prompt"), next: failure.next }
  const before = notices(w).length
  await choose(w)
  expect(notices(w).slice(before)).toEqual([`${failure.message("gateway.answer_prompt")}\n${failure.next}`])
})

test("prompt: a reply to a prompt the server shows closed sends nothing and shows no words", async () => {
  w = await sdkWorld()
  const p = `${T1}/prompt/1`
  w.gw.set(p, "Prompt", "status", "timed_out", T1)
  w.gw.set(p, "Prompt", "choices", ["yes", "no"], T1)
  // A later prompt on the same stream: once it shows, the closed one is in the replica.
  await openPrompt(w, `${T1}/prompt/2`)
  const before = notices(w).length
  await w.server.request({ type: "ui.reply", ui_id: p, value: 0 })
  expect(w.gw.answers).toEqual([])
  expect(notices(w).slice(before)).toEqual([])
})

const CATALOG = "h7://you/laptop/catalog/main"
const MODEL = `${CATALOG}/provider/claude/model/opus`
const EFFORT = { id: "effort", label: "Effort", help: "", kind: OptionKind.CHOICE, choices: ["low", "high"].map((v) => ({ value: v, label: v, help: "" })), default: "low", enabled: true, source: "builtin" }

/** The catalog lists one model, opus, with `options`, and the thread is on it. */
async function onOpus(world: World, options: (typeof EFFORT & { value?: string })[] = [EFFORT]): Promise<void> {
  world.gw.set(`${CATALOG}/provider/claude`, "Provider", "enabled", true)
  world.gw.set(MODEL, "Model", "label", "Opus")
  world.gw.set(MODEL, "Model", "options", options.map((o) => toBinary(OptionSchema, create(OptionSchema, o))))
  world.gw.set(`${T1}/selection/current`, "Selection", "provider", "claude", T1)
  world.gw.set(`${T1}/selection/current`, "Selection", "model", "opus", T1)
  await changedUntil(world.app, () => world.app.selectionLabels().model === "Opus")
}

test("catalog: the / menu is the window's own commands the catalog does not list, then the catalog's", async () => {
  w = await sdkWorld()
  const row = (name: string, source = "plugin:x") => toBinary(CommandSchema, create(CommandSchema, { name, description: `the ${name} command`, source }))
  w.gw.set(CATALOG, "Catalog", "commands", [row("plan"), row("model", "builtin"), row("quit", "client")])
  await changedUntil(w.app, () => w!.app.commandList().some((c) => c.name === "plan"))
  type(w.app, "/")
  expect(w.app.menu()!.map((c) => c.name)).toEqual(["clear", "resume", "plan", "model", "quit"])
  expect(w.app.menu()!.find((c) => c.name === "model")!.source).toBe("builtin")
})

test("catalog: an effort pick is catalog.select", async () => {
  w = await sdkWorld()
  await onOpus(w)
  press(w.app, char("e", { alt: true }))
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.calls.filter((c) => c.startsWith("select"))).toEqual([`select ${T1} {"thread":"${T1}","options":{"effort":"high"}}`])
})

/** Something in the catalog this window does not know (design section 4), and the notice detail it gives. */
type WarnRow = { name: string; write: (world: World) => Promise<void>; detail: string }

test.each<WarnRow>([
  { name: "an option kind", write: (world) => onOpus(world, [EFFORT, { ...EFFORT, id: "speed", kind: 99 as OptionKind }]), detail: "99" },
  { name: "a choice", write: (world) => onOpus(world, [{ ...EFFORT, value: "max" }]), detail: "effort=max" },
  { name: "a node type", write: async (world) => world.gw.setUnknown(`${CATALOG}/gadget/one`, "Gadget", 1, "x"), detail: "Gadget" },
])("catalog: $name this window does not know shows one notice, and the same warning again shows none", async ({ write, detail }) => {
  w = await sdkWorld()
  const world = w
  const warned = () => notices(world).filter((n) => n.includes("does not know") && n.includes(detail))
  await write(world)
  world.app.selectionLabels()
  await changedUntil(world.app, () => warned().length > 0)
  await write(world)
  world.app.selectionLabels()
  expect(warned().length).toBe(1)
})

/** The thread's prompt `n`, open, asking `question` with `choices`. */
function prompt(n: number, question: string, choices: string[]): string {
  const p = `${T1}/prompt/${n}`
  // Its choices go last: the App shows a prompt once they come.
  w!.gw.set(p, "Prompt", "status", "open", T1)
  w!.gw.set(p, "Prompt", "question", question, T1)
  w!.gw.set(p, "Prompt", "choices", choices, T1)
  return p
}

const shown = () => (w!.app.picker?.kind === "pick" ? w!.app.picker.uiId : undefined)

test("prompt: a second prompt waits until the first is answered", async () => {
  w = await sdkWorld()
  const sent = replies(w)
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
  const sent = replies(w)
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

test("notice: a Notice node the server removes stays in the transcript, marked resolved", async () => {
  w = await sdkWorld()
  const at = `${T1}/notice/n1`
  w.gw.set(at, "Notice", "level", "warn", T1)
  w.gw.set(at, "Notice", "message", "disk almost full", T1)
  const item = () => w!.app.transcript.items.find((i): i is Extract<typeof i, { kind: "notice" }> => i.kind === "notice" && i.id === at)
  await changedUntil(w.app, () => item() !== undefined)
  expect(item()).toMatchObject({ text: "disk almost full", level: "warn" })
  w.gw.remove(at, "Notice", T1)
  await changedUntil(w.app, () => item()?.resolved === true)
  expect(w.app.transcript.items.filter((i) => i.kind === "notice" && i.id === at)).toHaveLength(1)
})

test("agents: an Agent node under the shown thread is drawn live, numbered, and ends when the node says so", async () => {
  w = await sdkWorld()
  const at = `${T1}/agent/a7`
  w.gw.set(at, "Agent", "name", "explore the repo", T1)
  w.gw.set(at, "Agent", "status", "running", T1)
  await changedUntil(w.app, () => w!.app.agents.get("a7")?.state === "running")
  expect(w.app.agents.get("a7")).toMatchObject({ n: 1, name: "explore the repo" })
  w.gw.set(at, "Agent", "status", "done", T1)
  await changedUntil(w.app, () => w!.app.agents.get("a7")?.state === "done")
  expect(w.app.agents.get("a7")?.ended_at).toBeNumber()
})

test("agents: a nested Agent node names its parent agent", async () => {
  w = await sdkWorld()
  w.gw.set(`${T1}/agent/a7`, "Agent", "name", "lead", T1)
  w.gw.set(`${T1}/agent/a7/agent/b2`, "Agent", "name", "helper", T1)
  await changedUntil(w.app, () => w!.app.agents.has("a7/agent/b2"))
  expect(w.app.agents.get("a7/agent/b2")).toMatchObject({ n: 2, parent: "a7" })
})

test("prompt: a prompt with no choices is a question card, and the typed text is its answer", async () => {
  w = await sdkWorld()
  const at = `${T1}/prompt/9`
  w.gw.set(at, "Prompt", "question", "Name the branch", T1)
  w.gw.set(at, "Prompt", "choices", [], T1)
  w.gw.set(at, "Prompt", "status", "open", T1)
  await changedUntil(w.app, () => w!.app.cards.some((c) => c.kind === "questions"))
  w.advance(GUARD_MS)
  press(w.app, "enter")
  type(w.app, "fix/tokens")
  press(w.app, "enter")
  await waitFor(() => w!.gw.answers.length > 0, "the answer")
  expect(w.gw.answers).toEqual([{ prompt: at, answer: "fix/tokens", from: "h7://you/laptop/client/tui-1" }])
  expect(w.calls.filter((c) => c.startsWith("approve"))).toEqual([])
})

test("prompt: a free-text prompt answered elsewhere takes its card away", async () => {
  w = await sdkWorld()
  const at = `${T1}/prompt/9`
  w.gw.set(at, "Prompt", "question", "Name the branch", T1)
  w.gw.set(at, "Prompt", "choices", [], T1)
  w.gw.set(at, "Prompt", "status", "open", T1)
  await changedUntil(w.app, () => w!.app.cards.length > 0)
  w.gw.set(at, "Prompt", "status", "answered", T1)
  await changedUntil(w.app, () => w!.app.cards.length === 0)
})

test("usage limits: the window keeps the account's limits as the thread's backend last reported them", async () => {
  w = await sdkWorld()
  expect(w.app.usageLimits).toBeUndefined()
  say(w.gw, { kind: "limits", session: 0.42, weekly: 0.18, limited: false })
  await waitFor(() => w!.app.usageLimits?.session === 0.42, "the limits")
  expect(w.app.usageLimits).toEqual({ session: 0.42, weekly: 0.18, resetsAtMs: undefined, limited: false })
  const reset = Date.now() + 3_600_000
  say(w.gw, { kind: "limits", session: 1, resets_at_ms: reset, limited: true })
  await waitFor(() => w!.app.usageLimits?.limited === true, "limited")
  expect(w.app.usageLimits).toEqual({ session: 1, weekly: undefined, resetsAtMs: reset, limited: true })
})

test("usage limits: a limit that was hit ends at its reset", async () => {
  w = await sdkWorld()
  const reset = Date.now() + 3_600_000
  say(w.gw, { kind: "limits", session: 1, resets_at_ms: reset, limited: true })
  await waitFor(() => w!.app.limitsNow()?.limited === true, "limited")
  // The window draws again when it passes.
  expect(w.app.timers(reset - 1)).toBe(1)
  expect(w.app.limitsNow(reset - 1)?.limited).toBe(true)
  expect(w.app.limitsNow(reset)).toBeUndefined()
  expect(w.app.timers(reset)).toBeUndefined()
  // A limit with no reset time holds until the next report.
  say(w.gw, { kind: "limits", session: 1, limited: true })
  await waitFor(() => w!.app.usageLimits?.resetsAtMs === undefined, "no reset")
  expect(w.app.limitsNow(Number.MAX_SAFE_INTEGER)?.limited).toBe(true)
})

test("usage limits: a move to another backend or account clears those of the one it left", async () => {
  w = await sdkWorld()
  say(w.gw, { kind: "limits", limited: false, paid_extra: true })
  await waitFor(() => w!.app.usageLimits?.paidExtra === true, "paid extra usage")
  expect(usageSegment(w.app)?.map((x) => x.text).join("")).toBe("paid extra usage")
  say(w.gw, { kind: "swapped", from: "claude", backend: "claude.k7fm2q9x" })
  await waitFor(() => w!.app.usageLimits === undefined, "no limits")
  expect(usageSegment(w.app)).toBeUndefined()
  say(w.gw, { kind: "limits", session: 0.1, limited: false })
  await waitFor(() => w!.app.usageLimits?.session === 0.1, "the new account's limits")
  expect(w.app.usageLimits?.paidExtra).toBeUndefined()
})

test("usage limits: a new chat on the same account keeps its limits", async () => {
  w = await sdkWorld()
  say(w.gw, { kind: "limits", session: 0.5, limited: false })
  await waitFor(() => w!.app.usageLimits?.session === 0.5, "the limits")
  say(w.gw, { kind: "swapped", from: "claude", backend: "claude" })
  say(w.gw, { kind: "text", text: "after the swap" })
  await waitFor(() => hasText(w!.app, "after the swap"), "the entry after the swap")
  expect(w.app.usageLimits?.session).toBe(0.5)
})

test("usage limits: a thread shows what another thread on its account was told last", async () => {
  w = await sdkWorld()
  w.gw.set(T1, "Thread", "backend", "claude")
  say(w.gw, { kind: "limits", session: 0.1, limited: false })
  await waitFor(() => w!.app.usageLimits?.session === 0.1, "the thread's own limits")
  w.ports.limits.set("claude", { kind: "limits", session: 0.6, limited: false })
  w.ports.limits.set("claude.k7fm2q9x", { kind: "limits", session: 0.9, limited: false })
  w.ports.limitsChanged()
  await waitFor(() => w!.app.usageLimits?.session === 0.6, "the limits of its account")
})

test("usage limits: a move shows the last limits of the account it goes to", async () => {
  w = await sdkWorld()
  const work = "claude.k7fm2q9x"
  w.ports.limits.set("claude", { kind: "limits", session: 1, limited: true })
  // The window learns the thread's backend after its log.
  w.gw.set(T1, "Thread", "backend", "claude")
  await waitFor(() => w!.app.usageLimits?.limited === true, "limited")
  w.ports.limits.set(work, { kind: "limits", session: 0.2, limited: false })
  // The log says it before the thread's node does.
  say(w.gw, { kind: "swapped", from: "claude", backend: work })
  await waitFor(() => w!.app.usageLimits?.session === 0.2, "the limits of the new account")
  expect(w.app.usageLimits?.limited).toBe(false)
  // Back to one that reported nothing: no numbers, and none of the other's.
  w.ports.limits.clear()
  say(w.gw, { kind: "swapped", from: work, backend: "claude" })
  await waitFor(() => w!.app.usageLimits === undefined, "no limits")
})

test("usage limits: opening a thread asks for the limits of the account it moved to", async () => {
  w = await sdkWorld()
  w.gw.set(T1, "Thread", "backend", "claude")
  say(w.gw, { kind: "limits", session: 1, limited: true })
  say(w.gw, { kind: "swapped", from: "claude", backend: "codex.k7fm2q9x" })
  w.ports.limits.set("codex.k7fm2q9x", { kind: "limits", weekly: 0.3, limited: false })
  await w.app.open(T1)
  await waitFor(() => w!.app.usageLimits?.weekly === 0.3, "its limits")
  expect(w.app.usageLimits?.limited).toBe(false)
})

test("thread usage: the window reads the shown thread's context and cost from its Thread node", async () => {
  w = await sdkWorld()
  expect(w.app.threadUsage()?.costUsd).toBeUndefined()
  w.gw.set(T1, "Thread", "context_tokens", 46_000n, T1)
  w.gw.set(T1, "Thread", "context_window", 200_000n, T1)
  w.gw.set(T1, "Thread", "cost_micro_usd", 380_000n, T1)
  await waitFor(() => w!.app.threadUsage()?.costUsd === 0.38, "the cost")
  expect(w.app.threadUsage()).toEqual({ contextTokens: 46_000, contextWindow: 200_000, costUsd: 0.38 })
})

test("limits waits: the window keeps what waits on the server's Limits nodes", async () => {
  w = await sdkWorld()
  w.gw.set("h7://you/laptop/limits/main", "Limits", "rate_waiting", 3n)
  await waitFor(() => w!.app.serverWaits === 3, "3 waiting")
  w.gw.set("h7://you/laptop/limits/main", "Limits", "rate_waiting", 0n)
  await waitFor(() => w!.app.serverWaits === 0, "none waiting")
})

test("rename: the action puts /rename and the title in the input, and Enter is commands.run (the chats plugin's)", async () => {
  w = await sdkWorld()
  w.app.runAction("actions.rename_thread")
  expect(w.app.composer.text()).toStartWith("/rename ")
  w.app.composer.clear()
  type(w.app, "/rename the new name")
  press(w.app, "enter")
  await waitFor(() => w!.calls.includes(`run /rename the new name ${T1}`), "the rename")
  expect(w.calls.some((c) => c.startsWith("send"))).toBe(false)
})

test("pin and fork: the actions are /pin and /fork through commands.run, for the plugins", async () => {
  w = await sdkWorld()
  w.app.runAction("actions.pin_thread")
  await waitFor(() => w!.calls.includes(`run /pin ${T1}`), "the pin")
  w.app.runAction("actions.fork_thread")
  await waitFor(() => w!.calls.includes(`run /fork ${T1}`), "the fork")
})

test("pin and fork with no plugin to run them: a toast says so and nothing goes to the agent", async () => {
  w = await sdkWorld()
  w.ports.runCommand = async () => {
    throw new H7Error("h7/command_unknown", "no such command")
  }
  w.app.runAction("actions.pin_thread")
  await waitFor(() => w!.app.toast?.text === "No plugin runs /pin", "the pin toast")
  w.app.runAction("actions.fork_thread")
  await waitFor(() => w!.app.toast?.text === "No plugin runs /fork", "the fork toast")
  expect(w.calls.some((c) => c.startsWith("send"))).toBe(false)
})

test("/quit and /clear run in the window: the server is not asked", async () => {
  w = await sdkWorld()
  type(w.app, "/clear")
  press(w.app, "enter")
  await waitFor(() => w!.calls.filter((c) => c.startsWith("open ")).length === 2, "the new chat")
  type(w.app, "/quit")
  press(w.app, "enter")
  await untilApp(w.app, () => w!.app.quit)
  expect(w.calls.some((c) => c.startsWith("run "))).toBe(false)
})

test("/backend codex --new reaches the server as typed", async () => {
  w = await sdkWorld()
  type(w.app, "/backend codex --new")
  press(w.app, "enter")
  await waitFor(() => w!.calls.includes(`run /backend codex --new ${T1}`), "the command")
  expect(w.calls.some((c) => c.startsWith("send"))).toBe(false)
})

test("an agent's command the server does not know goes to the thread as typed", async () => {
  w = await sdkWorld()
  w.ports.runCommand = async () => {
    throw new H7Error("h7/command_unknown", "no such command")
  }
  type(w.app, "/compact now")
  press(w.app, "enter")
  await waitFor(() => w!.calls.includes("send /compact now"), "the send")
})

test("clear notice: with nothing the server can clear, the action says so", async () => {
  w = await sdkWorld()
  w.app.runAction("actions.clear_notice")
  await waitFor(() => w!.app.toast?.text.includes("No notice") === true, "the toast")
})

test("update: the server node's update_ready is the status line's ready update, and h7 update sets it", async () => {
  w = await sdkWorld()
  const node = "h7://you/laptop/server/main"
  w.gw.set(node, "Server", "update_ready", "0.6.1")
  await untilApp(w.app, () => w!.app.updateReady === "0.6.1")
  w.gw.set(node, "Server", "update_ready", undefined)
  await untilApp(w.app, () => w!.app.updateReady === undefined)
  // `h7 stop --when-idle --update` tells the server with commands.update_ready.
  await w.server.request({ type: "server.update_ready", version: "0.6.2" })
  expect(w.calls).toContain("update_ready 0.6.2")
})
