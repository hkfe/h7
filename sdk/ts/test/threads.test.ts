import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { Address, clearNotice, forkThread, fullAddressOf, H7Client, H7Error, newSeed, noticeIdOf, pinThread, renameThread, signerFromSeed } from "@h7/client"
import * as nt from "@h7/client/pb/h7/svc/notices_pb"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import { FakeGateway } from "@h7/client/testing"

const NODE = Address.parse("h7://you/laptop")
const T1 = "h7://you/laptop/thread/1"
const T2 = "h7://you/laptop/thread/2"

const open: H7Client[] = []
afterEach(async () => {
  for (const c of open.splice(0)) await c.close()
})

async function setup() {
  const gw = await FakeGateway.create(NODE)
  const c = await H7Client.connect({
    endpoint: "mem:",
    client: NODE.child("client", "tui-1"),
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: fullAddressOf(NODE),
  })
  open.push(c)
  return { gw, t: c.transport }
}

test("rename and pin are sent to the thread's own address with the given values", async () => {
  const { gw, t } = await setup()
  const got: unknown[] = []
  gw.handle("1", "rename", (args) => (got.push(fromBinary(th.RenameRequestSchema, args).title), toBinary(th.RenameReplySchema, create(th.RenameReplySchema))))
  gw.handle("1", "pin", (args) => (got.push(fromBinary(th.PinRequestSchema, args).pinned), toBinary(th.PinReplySchema, create(th.PinReplySchema))))
  await renameThread(t, T1, "new name")
  await pinThread(t, T1, true)
  await pinThread(t, T1, false)
  expect(got).toEqual(["new name", true, false])
})

test("fork resolves to the new thread and sends only the options given", async () => {
  const { gw, t } = await setup()
  const asked: th.ForkRequest[] = []
  gw.handle("1", "fork", (args) => (asked.push(fromBinary(th.ForkRequestSchema, args)), toBinary(th.ForkReplySchema, create(th.ForkReplySchema, { thread: T2 }))))
  expect(await forkThread(t, T1)).toBe(T2)
  expect(await forkThread(t, T1, { atSeq: 7n, title: "try b" })).toBe(T2)
  expect(asked.map((r) => [r.atSeq, r.title])).toEqual([
    [undefined, undefined],
    [7n, "try b"],
  ])
})

test("a refused fork rejects with the server's code, message and next step", async () => {
  const { gw, t } = await setup()
  gw.handle("1", "fork", () => {
    throw Object.assign(new Error("thread/1 cannot be forked: the codex backend cannot fork a thread"), { code: "h7/thread_cannot_fork" })
  })
  const e = await forkThread(t, T1).catch((x: unknown) => x)
  expect(e).toBeInstanceOf(H7Error)
  expect((e as H7Error).code).toBe("h7/thread_cannot_fork")
  expect((e as H7Error).message).toContain("cannot fork")
})

test("only a notice the notices service raised has a notices id", () => {
  const cases: [string, string | undefined][] = [
    ["h7://you/laptop/svc/notices/notice/n1", "n1"],
    [`${T1}/notice/n1`, undefined],
    ["h7://you/laptop/notice/n1", undefined],
    ["h7://you/laptop/svc/notices", undefined],
    ["not an address", undefined],
  ]
  for (const [address, id] of cases) expect([address, noticeIdOf(address)]).toEqual([address, id])
})

test("clearNotice clears a notices service notice by its id and skips any other", async () => {
  const { gw, t } = await setup()
  const ids: string[] = []
  gw.handle("notices", "clear", (args) => (ids.push(fromBinary(nt.ClearRequestSchema, args).id), toBinary(nt.ClearReplySchema, create(nt.ClearReplySchema, { cleared: true }))))
  expect(await clearNotice(t, "h7://you/laptop/svc/notices/notice/n1")).toBe(true)
  expect(await clearNotice(t, `${T1}/notice/n2`)).toBe(false)
  expect(ids).toEqual(["n1"])
})
