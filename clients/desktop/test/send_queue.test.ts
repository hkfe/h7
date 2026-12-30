// The send queue on H7 0.6: an App over the 0.6 link and its real service
// ports, on the SDK's FakeGateway with a queue that keeps the server's rules
// (server/threads/src/queue.rs).

import { afterEach, expect, test } from "bun:test"
import { create, type DescMessage, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { H7Client, newSeed, signerFromSeed } from "@h7/client"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"
import { FakeGateway } from "@h7/client/testing"

import { logDecoders } from "../src/connection/sdk/decode"
import { appAddressOf, servicePorts } from "../src/connection/sdk/ports"
import { SdkServer } from "../src/connection/sdk/server"
import { App } from "../src/state/app"
import type { Picture } from "../src/state/attachments"
import { waitFor } from "./helpers"
import { noNative } from "./mock"
import { NODE, T1 } from "./sdk_fakes"

const T2 = `${NODE}/thread/2`
const RED: Picture = { media_type: "image/png", data: "cmVk" }

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const bin = <D extends DescMessage>(schema: D, init: MessageInitShape<D>) => toBinary(schema, create(schema, init))

interface Item {
  id: string
  rev: bigint
  text: string
  images: number
}

/** A window on a thread whose turn runs; `T2` is idle. */
async function world() {
  const gw = await FakeGateway.create(NODE)
  let items: Item[] = []
  let next = 1
  const steered: string[] = []
  /** `mute` holds the tree back: replies overtake it. */
  const server = { mute: false }
  const show = () => {
    if (server.mute) return
    gw.set(T1, "Thread", "queued", items.map((item) => bin(QueuedMessageSchema, item)), T1)
  }
  const says = (text: string) => gw.append(T1, "thread.user_message", bin(th.UserMessageEventSchema, { text }))
  const at = ({ id, rev }: { id: string; rev: bigint }) => {
    const i = items.findIndex((item) => item.id === id && item.rev === rev)
    if (i < 0) throw Object.assign(new Error(`queued message ${id} was sent, withdrawn or changed since`), { code: "h7/thread_queue_changed" })
    return i
  }
  const queue = (text: string, images = 0) => {
    const item = { id: `q${next++}`, rev: 1n, text, images }
    items.push(item)
    show()
    return item.id
  }
  const edit = (id: string, text: string) => {
    items = items.map((item) => (item.id === id ? { ...item, text, rev: item.rev + 1n } : item))
    show()
  }
  const withdraw = (id: string) => {
    items = items.filter((item) => item.id !== id)
    show()
  }
  gw.handle("1", "send", (a) => {
    const r = fromBinary(th.SendRequestSchema, a)
    return bin(th.SendReplySchema, { queued: queue(r.text, r.images.length) })
  })
  gw.handle("1", "steer", (a) => {
    const { text } = fromBinary(th.SteerRequestSchema, a)
    steered.push(text)
    says(text)
    return bin(th.SteerReplySchema, {})
  })
  gw.handle("1", "queue_edit", (a) => {
    const r = fromBinary(th.QueueEditRequestSchema, a)
    at(r)
    edit(r.id, r.text)
    return bin(th.QueueEditReplySchema, { rev: r.rev + 1n })
  })
  gw.handle("1", "queue_withdraw", (a) => {
    const r = fromBinary(th.QueueWithdrawRequestSchema, a)
    at(r)
    withdraw(r.id)
    return bin(th.QueueWithdrawReplySchema, {})
  })
  const move = (r: { id: string; rev: bigint }, to: number) => {
    const [item] = items.splice(at(r), 1)
    items.splice(to, 0, item!)
    show()
  }
  gw.handle("1", "queue_move", (a) => {
    const r = fromBinary(th.QueueMoveRequestSchema, a)
    move(r, r.to)
    return bin(th.QueueMoveReplySchema, {})
  })
  gw.handle("1", "queue_send_now", (a) => {
    move(fromBinary(th.QueueSendNowRequestSchema, a), 0)
    return bin(th.QueueSendNowReplySchema, {})
  })
  // Each thread is there: a reply with an empty `info`.
  gw.handle("threads", "get", () => new Uint8Array([0x0a, 0]))
  for (const [thread, status] of [[T1, "running"], [T2, "idle"]] as const) {
    gw.set(thread, "Thread", "title", thread.slice(-1), thread)
    gw.set(thread, "Thread", "status", status, thread)
  }
  const client = await H7Client.connect({
    endpoint: "mem:",
    client: NODE.child("client", "desktop"),
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    addressOf: appAddressOf(NODE),
    wire: { redialInitialMs: 5, redialMaxMs: 20 },
  })
  const link = new SdkServer(client, servicePorts(client), logDecoders())
  closers.push(() => link.close())
  const app = new App(link, noNative)
  await app.enter()
  const open = async (id: string) => {
    await app.session.open({ session_id: id, cwd: "/work", title: "one" })
    expect(app.session.info?.session_id).toBe(id)
  }
  await waitFor(() => app.threads.get(T1) !== undefined && app.threads.get(T2) !== undefined, "the threads")
  await open(T1)
  const w = {
    gw,
    app,
    open,
    server,
    steered,
    queue,
    edit,
    withdraw,
    show,
    held: () => items.map(({ text, images }) => [text, images]),
    /** The turn ended: the first message goes. */
    goes: () => {
      const item = items.shift()!
      show()
      says(item.text)
    },
    list: () => app.sends.queue().map((item) => item.text),
    rows: () => app.sends.shown().map((one) => one.message.text),
    users: () => app.session.page?.transcript.items.flatMap((item) => (item.kind === "user" ? [item.text] : [])) ?? [],
    said: () => app.composer.said?.text,
    box: () => app.composer.draft.text,
    enter: async (text: string, steer = false) => {
      app.composer.type(text)
      await app.composer.enter(steer)
    },
    /** Once `texts` wait and nothing is on its way. */
    waits: (...texts: string[]) => waitFor(() => JSON.stringify(w.list()) === JSON.stringify(texts) && w.rows().length === 0, `${texts} to wait`),
  }
  return w
}

test("what waits shows in order, another client's too, and again after the thread is opened again", async () => {
  const w = await world()
  w.queue("theirs")
  await w.enter("mine")
  await w.waits("theirs", "mine")
  await w.open(T2)
  expect(w.list()).toEqual([])
  await w.open(T1)
  await w.waits("theirs", "mine")
  // Its turn comes: one row in the chat, none left behind.
  w.goes()
  w.goes()
  await waitFor(() => w.users().length === 2, "the rows")
  await w.waits()
  expect(w.users()).toEqual(["theirs", "mine"])
})

test("a message is in one place only, whether the reply or the queue comes first", async () => {
  for (const late of [false, true]) {
    const w = await world()
    w.server.mute = late
    await w.enter("next")
    if (late) {
      await Bun.sleep(20)
      // Not listed yet: its own row stays.
      expect(w.rows()).toEqual(["next"])
      w.server.mute = false
      w.show()
    }
    await w.waits("next")
    w.goes()
    await waitFor(() => w.users().length === 1, "its row")
    await w.waits()
  }
})

test("edited, moved and sent now, a message keeps its picture, also on its row in the chat", async () => {
  const w = await world()
  await w.enter("first")
  await w.waits("first")
  expect(w.app.sends.send({ text: "look [Image #1]", chips: [{ mark: "[Image #1]", kind: "image", image: RED }] })).toBe(true)
  await waitFor(() => w.list().length === 2, "both")
  const second = () => w.app.sends.queue().find(({ images }) => images === 1)!
  await w.app.composer.edit(second())
  w.app.composer.type("look here")
  await w.app.composer.enter()
  await w.waits("first", "look here")
  expect(await w.app.sends.move(second(), 0)).toBe("done")
  await w.waits("look here", "first")
  expect(await w.app.sends.move(second(), 1)).toBe("done")
  await w.waits("first", "look here")
  expect(await w.app.sends.sendNow(second())).toBe("done")
  await w.waits("look here", "first")
  expect(w.held()).toEqual([
    ["look here", 1],
    ["first", 0],
  ])
  w.goes()
  await waitFor(() => w.users().length === 1, "its row")
  const row = w.app.session.page!.transcript.items.findLast((item) => item.kind === "user")!
  expect(w.app.sends.picturesOf(row)).toEqual([RED])
})

test("a change that came too late says what became of the message, and the edited text stays", async () => {
  const w = await world()
  const id = w.queue("one")
  await w.waits("one")
  const seen = w.app.sends.queue()[0]!
  // Another window changed it, and this one has not heard yet.
  w.server.mute = true
  w.edit(id, "theirs")
  const late = w.app.sends.move(seen, 0)
  await Bun.sleep(30)
  w.server.mute = false
  w.show()
  expect(await late).toBe("stale")
  expect(w.said()).toBe("That message changed in another window: look again")
  // The same for an edit: Enter again saves it.
  await w.waits("theirs")
  await w.app.composer.edit(w.app.sends.queue()[0]!)
  w.app.composer.type("mine")
  w.edit(id, "theirs again")
  await w.waits("theirs again")
  await w.app.composer.enter()
  expect(w.said()).toBe("Another window changed that message first: Enter again saves yours over it")
  expect(w.box()).toBe("mine")
  await w.app.composer.enter()
  await w.waits("mine")
  // Sent while it is edited, before the window heard of it.
  await w.app.composer.edit(w.app.sends.queue()[0]!)
  w.app.composer.type("better")
  w.server.mute = true
  w.goes()
  const saved = w.app.composer.enter()
  await Bun.sleep(30)
  w.server.mute = false
  w.show()
  await saved
  expect(w.said()).toBe("That message is no longer queued (sent or withdrawn): your text stays in the composer")
  expect(w.box()).toBe("better")
  expect(w.app.composer.editing).toBeUndefined()
  expect(await w.app.sends.withdraw(seen)).toBe("gone")
  expect(w.said()).toBe("That message is no longer queued: it was sent or withdrawn")
})

test("one taken out, here or in another window, leaves nothing to a later one with the same words", async () => {
  for (const here of [true, false]) {
    const w = await world()
    await w.enter("again")
    await w.waits("again")
    if (here) await w.app.composer.withdraw(w.app.sends.queue()[0]!)
    else w.withdraw("q1")
    await w.waits()
    // Into the turn: only its row in the chat, and no copy beside it.
    await w.enter("again", true)
    await waitFor(() => w.users().length === 1, "its row")
    await waitFor(() => w.rows().length === 0, "no copy left")
    expect(w.steered).toEqual(["again"])
  }
})

test("a message steered goes into the turn past the queue, as before", async () => {
  const w = await world()
  await w.enter("later")
  await w.waits("later")
  await w.enter("now", true)
  await waitFor(() => w.users().length === 1, "its row")
  await w.waits("later")
  expect(w.steered).toEqual(["now"])
  expect(w.users()).toEqual(["now"])
})
