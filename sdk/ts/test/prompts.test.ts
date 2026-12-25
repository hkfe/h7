// Answering Prompt nodes (spec 9.3 and 10.1, Plan 8's answer_prompt
// function remote, Plan 12 Task 9): the wire shape, first answer wins
// across clients, answers to a prompt that is gone, and an answer that
// crosses a reconnect reaching the gateway once.
//
// Helpers stay in this file; it uses only public exports and src/testing.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { afterEach, expect, test } from "bun:test"

import { CallSchema, ReplySchema } from "../src/gen/pb/h7/svc/common_pb"
import { AnswerPromptRemoteReplySchema, AnswerPromptRemoteSchema } from "../src/gen/pb/h7/svc/gateway_pb"
import { Address, type Conn, type DialFn, type Envelope, H7Client, H7Error, idHex, newSeed, signerFromSeed } from "../src/index"
import { FakeGateway, type TestPeer } from "../src/testing"

const NODE = Address.parse("h7://you/laptop")
const GW = NODE.child("gateway", "main")
const T1 = "h7://you/laptop/thread/1"
const PROMPT = `${T1}/prompt/1`
const FAST = { redialInitialMs: 5, redialMaxMs: 20 }

const clients: H7Client[] = []
afterEach(async () => {
  for (const c of clients.splice(0)) await c.close()
})

const until = async (what: string, f: () => boolean, ms = 3000) => {
  const end = Date.now() + ms
  while (!f()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(2)
  }
}

async function connect(gw: FakeGateway, name = "tui-1", dial: DialFn = gw.dial): Promise<H7Client> {
  const c = await H7Client.connect({ endpoint: "mem:", client: NODE.child("client", name), signer: await signerFromSeed(newSeed()), dial, wire: FAST })
  clients.push(c)
  return c
}

/** The answer_prompt calls the gateway's peer received (after its dedupe window). */
function answerCalls(gw: FakeGateway): Envelope[] {
  return gw.peer.received.filter((e) => {
    if (e.kind !== "call") return false
    const t = fromBinary(CallSchema, e.payload).target
    return t.case === "remote" && t.value === "gateway.answer_prompt"
  })
}

/**
 * Wraps a dial so the client's conns are tapped: what the client sends is
 * recorded, and the node's ack of an envelope `loseAck` picks (decided as it
 * is sent, on that connection only) never reaches the client.
 */
function tapped(dial: DialFn, loseAck: (env: Envelope) => boolean) {
  const out: { conn: number; env: Envelope }[] = []
  const lost = new Set<string>()
  let conns = 0
  const wrapped: DialFn = async (endpoint, cfg) => {
    const inner: Conn = await dial(endpoint, cfg)
    const n = ++conns
    return {
      info: inner.info,
      send: (env) => {
        out.push({ conn: n, env })
        if (n === 1 && loseAck(env)) lost.add(idHex(env.id))
        return inner.send(env)
      },
      recv: async () => {
        for (;;) {
          const env = await inner.recv()
          if (env && env.kind === "ack" && n === 1 && env.cause && lost.has(idHex(env.cause))) continue
          return env
        }
      },
      close: () => inner.close(),
    }
  }
  return { dial: wrapped, out }
}

test("answerPrompt invokes gateway.answer_prompt with the prompt and the answer", async () => {
  const gw = await FakeGateway.create(NODE)
  const c = await connect(gw)
  gw.set(PROMPT, "Prompt", "question", "ok?", T1)
  expect(await c.answerPrompt(PROMPT, "yes")).toBe(true)
  const [call, ...rest] = answerCalls(gw)
  expect(rest).toEqual([])
  expect(call!.kind).toBe("call")
  expect(call!.to.toString()).toBe(GW.toString())
  expect(call!.from.toString()).toBe(c.address.toString())
  const body = fromBinary(CallSchema, call!.payload)
  expect(body.target).toEqual({ case: "remote", value: "gateway.answer_prompt" })
  const req = fromBinary(AnswerPromptRemoteSchema, body.args)
  expect(req.prompt).toBe(PROMPT)
  expect(req.answer).toBe("yes")
  expect(gw.answers).toEqual([{ prompt: PROMPT, answer: "yes", from: c.address.toString() }])
})

test("the reply's won is what answerPrompt resolves, false included", async () => {
  const gw = await FakeGateway.create(NODE)
  const inner = gw.peer.handler
  gw.peer.handler = {
    onEnvelope(env, peer: TestPeer, from) {
      if (env.kind === "call" && fromBinary(CallSchema, env.payload).target.value === "gateway.answer_prompt") {
        const won = toBinary(AnswerPromptRemoteReplySchema, create(AnswerPromptRemoteReplySchema, { won: false }))
        peer.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "ok", value: won } })))
        return
      }
      inner?.onEnvelope(env, peer, from)
    },
  }
  const c = await connect(gw)
  expect(await c.answerPrompt(PROMPT, "yes")).toBe(false)
})

test("a refusal other than answered or expired is not swallowed: it rejects with its code", async () => {
  const gw = await FakeGateway.create(NODE)
  const inner = gw.peer.handler
  gw.peer.handler = {
    onEnvelope(env, peer: TestPeer, from) {
      if (env.kind === "call" && fromBinary(CallSchema, env.payload).target.value === "gateway.answer_prompt") {
        const error = { code: "h7/warden_denied", message: "no grant for prompts", next: "ask the owner", cause: "", details: new Uint8Array() }
        peer.reply(env, "reply", toBinary(ReplySchema, create(ReplySchema, { result: { case: "error", value: error } })))
        return
      }
      inner?.onEnvelope(env, peer, from)
    },
  }
  const c = await connect(gw)
  const e = await c.answerPrompt(PROMPT, "yes").catch((x: unknown) => x)
  expect(e).toBeInstanceOf(H7Error)
  expect((e as H7Error).code).toBe("h7/warden_denied")
  expect((e as H7Error).next).toBe("ask the owner")
})

test("two clients answering one Prompt both resolve and only the first gets won=true", async () => {
  const gw = await FakeGateway.create(NODE)
  const a = await connect(gw, "tui-1")
  const b = await connect(gw, "tui-2")
  gw.set(PROMPT, "Prompt", "question", "ok?", T1)
  const [wa, wb] = await Promise.all([a.answerPrompt(PROMPT, "from a"), b.answerPrompt(PROMPT, "from b")])
  expect([wa, wb].filter(Boolean).length).toBe(1)
  // The winner is the one the gateway saw first, and only its answer counts.
  expect(gw.answers.length).toBe(1)
  const winner = wa ? a : b
  expect(gw.answers[0]!.from).toBe(winner.address.toString())
  expect(gw.answers[0]!.answer).toBe(wa ? "from a" : "from b")
  expect(answerCalls(gw).length).toBe(2)
  // Both links are still up: neither client saw the other's reply.
  expect(gw.peer.connections).toBe(2)
  expect(gw.attaches).toBe(2)
  // A late third answer from the winner loses too.
  expect(await winner.answerPrompt(PROMPT, "again")).toBe(false)
})

test("answering after the prompt node left the replica resolves false or gives a coded error", async () => {
  const gw = await FakeGateway.create(NODE)
  const c = await connect(gw)
  gw.set(PROMPT, "Prompt", "question", "ok?", T1)
  const sub = c.tree("thread/**")
  await sub.ready
  expect(sub.replica.node(PROMPT)).toBeDefined()
  gw.remove(PROMPT, "Prompt")
  await until("the removal", () => sub.replica.node(PROMPT) === undefined)
  const got = await c.answerPrompt(PROMPT, "yes").catch((e: unknown) => e)
  if (got instanceof H7Error) expect(got.code).toMatch(/^h7\/prompt_/)
  else expect(got).toBe(false)
  expect(gw.answers).toEqual([])
})

test("an answer during a reconnect is delivered once", async () => {
  const gw = await FakeGateway.create(NODE)
  // The gateway gets the answer and replies, but its ack never reaches the
  // client, so the client's link still owes it when the connection drops.
  const isAnswer = (e: Envelope) => e.kind === "call" && fromBinary(CallSchema, e.payload).target.value === "gateway.answer_prompt"
  const tap = tapped(gw.dial, isAnswer)
  const c = await connect(gw, "tui-1", tap.dial)
  gw.set(PROMPT, "Prompt", "question", "ok?", T1)
  const sent = () => tap.out.filter((o) => isAnswer(o.env))
  expect(await c.answerPrompt(PROMPT, "yes")).toBe(true)
  expect(sent().map((o) => o.conn)).toEqual([1])
  await gw.drop()
  await until("the resend on the new connection", () => sent().length === 2, 5000)
  expect(idHex(sent()[1]!.env.id)).toBe(idHex(sent()[0]!.env.id))
  await Bun.sleep(50)
  // Delivered once: the resent copy fell in the gateway's dedupe window.
  expect(answerCalls(gw).length).toBe(1)
  expect(gw.answers).toEqual([{ prompt: PROMPT, answer: "yes", from: c.address.toString() }])
  expect(gw.attaches).toBe(2)
}, 10_000)

test("an answer sent while the link is down goes out once on the next connection", async () => {
  const gw = await FakeGateway.create(NODE)
  const c = await connect(gw)
  gw.set(PROMPT, "Prompt", "question", "ok?", T1)
  const down = c.status.next((s) => s === "down")
  const dropping = gw.drop()
  await down
  const won = c.answerPrompt(PROMPT, "yes")
  await dropping
  expect(await won).toBe(true)
  await Bun.sleep(50)
  expect(answerCalls(gw).length).toBe(1)
  expect(gw.answers.length).toBe(1)
}, 10_000)
