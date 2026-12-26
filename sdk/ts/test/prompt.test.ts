import { afterEach, expect, test } from "bun:test"

import { Address, type AnswerResult, answerPrompt, ChoiceList, H7Client, H7Error, newSeed, openPrompts, promptView, signerFromSeed } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

const NODE = Address.parse("h7://you/laptop")
const ME = NODE.child("client", "tui-1")
const T1 = "h7://you/laptop/thread/1"
const T2 = "h7://you/laptop/thread/2"
const P1 = `${T1}/prompt/1`

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

interface PromptInit {
  question?: string
  choices?: string[]
  status?: string
  answer?: string
  deadline?: number | bigint
}

function putPrompt(gw: FakeGateway, address: string, thread: string, p: PromptInit): void {
  gw.set(address, "Prompt", "question", p.question ?? "Run the tests?", thread)
  if (p.choices) gw.set(address, "Prompt", "choices", p.choices, thread)
  gw.set(address, "Prompt", "status", p.status ?? "open", thread)
  if (p.answer) gw.set(address, "Prompt", "answer", p.answer, thread)
  if (p.deadline !== undefined) gw.set(address, "Prompt", "deadline_ms", p.deadline, thread)
}

/** A client attached to a fake gateway, with a ready replica of `pattern` holding the given prompts. */
async function setup(prompts: { address: string; thread: string; p: PromptInit }[], pattern = "thread/**") {
  const gw = await FakeGateway.create(NODE)
  for (const { address, thread, p } of prompts) putPrompt(gw, address, thread, p)
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial })
  open.push(c)
  const sub = c.tree(pattern)
  await sub.ready
  return { gw, c, replica: sub.replica }
}

/** The server's error a lost answer carries, as plain fields. */
function lostCode(r: AnswerResult): { kind: string; code?: string; message?: string; next?: string } {
  if (r.kind !== "lost") return { kind: r.kind }
  return { kind: r.kind, ...(r.error ? { code: r.error.code, message: r.error.message, next: r.error.next } : {}) }
}

test("a prompt view keeps the server's question, choices and status", async () => {
  const { replica } = await setup([{ address: P1, thread: T1, p: { question: "Pick one", choices: ["yes", "no"] } }])
  const view = promptView(replica, P1)
  expect(view?.question).toBe("Pick one")
  expect(view?.choices).toEqual(["yes", "no"])
  expect(view?.status).toBe("open")
  expect(view?.open).toBe(true)
})

test("a prompt's choosable feeds a ChoiceList whose chosen value is the answer", async () => {
  const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: { choices: ["yes", "no"] } }])
  const view = promptView(replica, P1)
  if (!view) throw new Error("no prompt view")
  const picker = new ChoiceList(view.choosable)
  expect(picker.all.map((r) => [r.value, r.label])).toEqual([
    ["yes", "yes"],
    ["no", "no"],
  ])
  const chosen = picker.enter()
  if (chosen?.kind !== "chosen") throw new Error("nothing chosen")
  expect(chosen.id).toBe(P1)
  expect(await answerPrompt(c, replica, chosen.id, chosen.value)).toEqual({ kind: "answered" })
  expect(gw.answers.map((a) => [a.prompt, a.answer])).toEqual([[P1, "yes"]])
})

test("a closed prompt's choosable is disabled with no SDK-made reason, and holds the answer", async () => {
  const { replica } = await setup([{ address: P1, thread: T1, p: { choices: ["yes", "no"], status: "answered", answer: "no" } }])
  const choosable = promptView(replica, P1)?.choosable
  expect(choosable?.enabled).toBe(false)
  expect(choosable?.reason).toBeUndefined()
  expect(choosable?.value).toBe("no")
})

test("deadline_ms reads as unix ms, a bigint past 2^53 clamps to the largest safe number, and none is 0", async () => {
  const cases: { name: string; deadline?: number | bigint; want: number }[] = [
    { name: "number", deadline: 1_700_000_000_000, want: 1_700_000_000_000 },
    { name: "huge bigint", deadline: 2n ** 60n, want: Number.MAX_SAFE_INTEGER },
    { name: "none", want: 0 },
  ]
  for (const tc of cases) {
    const { replica } = await setup([{ address: P1, thread: T1, p: tc.deadline === undefined ? {} : { deadline: tc.deadline } }])
    expect({ name: tc.name, got: promptView(replica, P1)?.deadlineMs }).toEqual({ name: tc.name, got: tc.want })
    for (const o of open.splice(0)) await o.close()
  }
})

test("promptView gives undefined for a missing node or a node of another type", async () => {
  const gw = await FakeGateway.create(NODE)
  gw.set(T1, "Thread", "title", "first", T1)
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial })
  open.push(c)
  const sub = c.tree("thread/**")
  await sub.ready
  expect(promptView(sub.replica, P1)).toBeUndefined()
  expect(promptView(sub.replica, T1)).toBeUndefined()
})

test("openPrompts lists only open prompts, under an address when given", async () => {
  const { replica } = await setup([
    { address: P1, thread: T1, p: {} },
    { address: `${T1}/prompt/2`, thread: T1, p: { status: "timed_out" } },
    { address: `${T2}/prompt/1`, thread: T2, p: {} },
  ])
  expect(openPrompts(replica).map((p) => p.address).sort()).toEqual([P1, `${T2}/prompt/1`])
  expect(openPrompts(replica, T1).map((p) => p.address)).toEqual([P1])
  expect(openPrompts(replica, "h7://you/laptop/thread/9")).toEqual([])
})

test("a lost answer carries the server's error for each way a prompt closes", async () => {
  const cases: { name: string; close: (gw: FakeGateway, c: H7Client, replica: Awaited<ReturnType<typeof setup>>["replica"]) => Promise<void>; code: string }[] = [
    { name: "answered first", close: async (_gw, c, replica) => void (await answerPrompt(c, replica, P1, "yes")), code: "h7/prompt_answered" },
    { name: "timed out", close: async (gw) => gw.expirePrompt(P1), code: "h7/prompt_expired" },
    { name: "unknown to the server", close: async (gw) => gw.remove(P1, "Prompt", T1), code: "h7/prompt_unknown" },
  ]
  for (const tc of cases) {
    const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: { choices: ["yes", "no"] } }])
    await tc.close(gw, c, replica)
    const got = lostCode(await answerPrompt(c, replica, P1, "no"))
    expect({ name: tc.name, kind: got.kind, code: got.code }).toEqual({ name: tc.name, kind: "lost", code: tc.code })
    expect({ name: tc.name, next: got.next }).toEqual({ name: tc.name, next: "nothing to do: the prompt is closed for every client" })
    for (const o of open.splice(0)) await o.close()
  }
})

test("any other server error is thrown as the server's H7Error", async () => {
  const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: {} }])
  gw.answerFailure = { code: "h7/gateway_not_granted", message: "the grant does not allow this remote", next: "ask for a grant that names this tool" }
  const err = await answerPrompt(c, replica, P1, "yes").catch((e: unknown) => e)
  expect(err).toBeInstanceOf(H7Error)
  expect([(err as H7Error).code, (err as H7Error).message]).toEqual(["h7/gateway_not_granted", "the grant does not allow this remote"])
})

test("an answer to a prompt the replica shows as closed is not sent", async () => {
  const cases: { name: string; p: PromptInit; want: AnswerResult }[] = [
    { name: "answered", p: { choices: ["yes", "no"], status: "answered", answer: "yes" }, want: { kind: "not_open", status: "answered" } },
    { name: "timed out", p: { status: "timed_out" }, want: { kind: "not_open", status: "timed_out" } },
  ]
  for (const tc of cases) {
    const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: tc.p }])
    expect({ name: tc.name, got: await answerPrompt(c, replica, P1, "no") }).toEqual({ name: tc.name, got: tc.want })
    expect({ name: tc.name, sent: gw.answers.length }).toEqual({ name: tc.name, sent: 0 })
    for (const o of open.splice(0)) await o.close()
  }
})

test("a prompt the replica does not hold is sent, and the server decides", async () => {
  // The replica covers thread/2 only, so it never sees the prompt on thread/1.
  const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: { choices: ["yes", "no"] } }], "thread/2/**")
  expect(promptView(replica, P1)).toBeUndefined()
  expect(await answerPrompt(c, replica, P1, "yes")).toEqual({ kind: "answered" })
  expect(gw.answers.map((a) => a.answer)).toEqual(["yes"])
})

test("any answer text is sent as typed; the server, not the SDK, judges it", async () => {
  const cases: { name: string; p: PromptInit; answer: string }[] = [
    { name: "free text", p: { question: "Name the branch" }, answer: "fix/ws reconnect" },
    { name: "text outside the choices", p: { choices: ["yes", "no"] }, answer: "Other: only the unit tests" },
  ]
  for (const tc of cases) {
    const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: tc.p }])
    expect({ name: tc.name, got: await answerPrompt(c, replica, P1, tc.answer) }).toEqual({ name: tc.name, got: { kind: "answered" } })
    expect({ name: tc.name, sent: gw.answers.map((a) => a.answer) }).toEqual({ name: tc.name, sent: [tc.answer] })
    for (const o of open.splice(0)) await o.close()
  }
})
