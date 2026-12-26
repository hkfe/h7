import { afterEach, expect, test } from "bun:test"

import { Address, type AnswerResult, answerPrompt, H7Client, newSeed, openPrompts, promptView, signerFromSeed } from "@h7/client"
import { OptionKind } from "@h7/client/pb/h7/svc/catalog_pb"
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
}

function putPrompt(gw: FakeGateway, address: string, thread: string, p: PromptInit): void {
  gw.set(address, "Prompt", "question", p.question ?? "Run the tests?", thread)
  if (p.choices) gw.set(address, "Prompt", "choices", p.choices, thread)
  gw.set(address, "Prompt", "status", p.status ?? "open", thread)
  if (p.answer) gw.set(address, "Prompt", "answer", p.answer, thread)
}

/** A client attached to a fake gateway, with a ready replica of thread/** holding the given prompts. */
async function setup(prompts: { address: string; thread: string; p: PromptInit }[]) {
  const gw = await FakeGateway.create(NODE)
  for (const { address, thread, p } of prompts) putPrompt(gw, address, thread, p)
  const c = await H7Client.connect({ endpoint: "mem:", client: ME, signer: await signerFromSeed(newSeed()), dial: gw.dial })
  open.push(c)
  const sub = c.tree("thread/**")
  await sub.ready
  return { gw, c, replica: sub.replica }
}

test("a prompt with choices is one choice Option with the server's words", async () => {
  const { replica } = await setup([{ address: P1, thread: T1, p: { question: "Pick one", choices: ["yes", "no"] } }])
  const view = promptView(replica, P1)
  expect(view?.open).toBe(true)
  expect(view?.option.id).toBe(P1)
  expect(view?.option.label).toBe("Pick one")
  expect(view?.option.kind).toBe(OptionKind.CHOICE)
  expect(view?.option.choices.map((c) => [c.value, c.label, c.help])).toEqual([
    ["yes", "yes", ""],
    ["no", "no", ""],
  ])
  expect(view?.option.enabled).toBe(true)
  expect(view?.option.reason).toBeUndefined()
})

test("a prompt without choices is a text Option", async () => {
  const { replica } = await setup([{ address: P1, thread: T1, p: {} }])
  expect(promptView(replica, P1)?.option.kind).toBe(OptionKind.TEXT)
  expect(promptView(replica, P1)?.option.choices).toEqual([])
})

test("a closed prompt's Option is disabled, with the server's status as the reason and its answer as the value", async () => {
  const { replica } = await setup([{ address: P1, thread: T1, p: { choices: ["yes", "no"], status: "answered", answer: "no" } }])
  const option = promptView(replica, P1)?.option
  expect(option?.enabled).toBe(false)
  expect(option?.reason).toBe("answered")
  expect(option?.value).toBe("no")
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

test("the first answer wins and the second is lost", async () => {
  const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: { choices: ["yes", "no"] } }])
  expect(await answerPrompt(c, replica, P1, "yes")).toEqual({ kind: "answered" })
  // The replica has not seen the outcome yet, so the second answer is sent and the server says no.
  expect(await answerPrompt(c, replica, P1, "no")).toEqual({ kind: "lost", status: "open" })
  expect(gw.answers.map((a) => [a.prompt, a.answer])).toEqual([[P1, "yes"]])
})

test("answers that are refused locally send nothing", async () => {
  const cases: { name: string; p?: PromptInit; answer: string; want: AnswerResult }[] = [
    { name: "closed prompt", p: { choices: ["yes", "no"], status: "answered", answer: "yes" }, answer: "no", want: { kind: "not_open", status: "answered" } },
    { name: "timed out prompt", p: { status: "timed_out" }, answer: "anything", want: { kind: "not_open", status: "timed_out" } },
    { name: "missing prompt", answer: "yes", want: { kind: "not_open" } },
    { name: "value outside the choices", p: { choices: ["yes", "no"] }, answer: "maybe", want: { kind: "not_a_choice" } },
    { name: "choice with other case", p: { choices: ["yes", "no"] }, answer: "Yes", want: { kind: "not_a_choice" } },
  ]
  for (const tc of cases) {
    const { gw, c, replica } = await setup(tc.p ? [{ address: P1, thread: T1, p: tc.p }] : [])
    expect({ name: tc.name, got: await answerPrompt(c, replica, P1, tc.answer) }).toEqual({ name: tc.name, got: tc.want })
    expect({ name: tc.name, sent: gw.answers.length }).toEqual({ name: tc.name, sent: 0 })
    for (const o of open.splice(0)) await o.close()
  }
})

test("free text is sent as typed when the prompt has no choices", async () => {
  const { gw, c, replica } = await setup([{ address: P1, thread: T1, p: { question: "Name the branch" } }])
  expect(await answerPrompt(c, replica, P1, "fix/ws reconnect")).toEqual({ kind: "answered" })
  expect(gw.answers.map((a) => a.answer)).toEqual(["fix/ws reconnect"])
})
