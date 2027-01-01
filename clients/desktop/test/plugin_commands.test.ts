// Commands of plugins on H7 0.6, and what H7's own say: the window over the
// 0.6 adapter over the SDK's FakeGateway. Which lines the core lets through
// is tested in src-tauri/src/wire/commands.rs.

import { afterEach, expect, test } from "bun:test"
import { create, toBinary } from "@bufbuild/protobuf"
import { CommandSchema } from "@h7/client/pb/h7/svc/catalog_pb"

import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { NODE } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof openSdkWindow>>
afterEach(() => w.end())

type Answer = { handled: boolean; text?: string; send?: string } | Error

/** A window on thread 1, or on the home screen, whose server lists `/usage` of a plugin and its own `/version`. */
async function world({ home = false } = {}) {
  w = await openSdkWindow(new Clock(), [{ title: "one", cwd: "/work/demo" }], home ? undefined : 1)
  const { app, gw, ports } = w
  const ran: string[] = []
  const sent: string[] = []
  const world = { app, ran, sent, answer: { handled: true } as Answer }
  ports.runCommand = async ({ name, args, thread, cwd }) => {
    ran.push(`/${name} ${args} in ${thread ?? cwd}`)
    if (world.answer instanceof Error) throw world.answer
    return world.answer
  }
  const send = ports.send
  ports.send = async (req) => (sent.push(req.text), send(req))
  const command = (name: string, source: string) => toBinary(CommandSchema, create(CommandSchema, { name, description: name, source }))
  gw.set(`${NODE}/catalog/main`, "Catalog", "commands", [command("usage", "plugin:usage"), command("version", "builtin")] as never)
  if (home) app.newThread("/work/demo")
  const place = home ? { cwd: "/work/demo" } : { session_id: w.threads[0]!, cwd: "/work/demo" }
  await waitFor(() => (void app.commands.load(place), app.commands.of(place)?.some((c) => c.name === "usage") === true), "the commands")
  const enter = async (text: string) => {
    app.composer.type(text)
    await app.composer.enter()
  }
  return Object.assign(world, { enter })
}

test("a plugin's command runs for the thread, and never goes to the agent as words", async () => {
  const one = await world()
  await one.enter("/usage 7d")
  await waitFor(() => one.ran.length === 1, "the command")
  expect(one.ran).toEqual([`/usage 7d in ${w.threads[0]}`])
  await waitFor(() => one.app.sends.all.length === 0, "its row gone")
  one.answer = { handled: false }
  await one.enter("/usage")
  await waitFor(() => one.app.composer.said !== undefined, "why it did not run")
  expect(one.app.composer.said!.text).toContain("has no /usage any more")
  expect(one.app.composer.draft.text).toBe("/usage")
  expect(one.sent).toEqual([])
})

test("what a command has for the agent goes in its place, and is the row shown", async () => {
  const one = await world()
  one.answer = { handled: false, send: "Look at the usage of this week." }
  await one.enter("/usage 7d")
  await waitFor(() => one.sent.length === 1, "the words sent")
  expect(one.sent).toEqual(["Look at the usage of this week."])
  expect(one.app.sends.all.map(({ message }) => message.text)).toEqual(["Look at the usage of this week."])
  expect(one.app.composer.draft.text).toBe("")
})

test("/quit closes the window, in a chat and without one", async () => {
  for (const home of [false, true]) {
    const one = await world({ home })
    let closed = 0
    one.app.native.closeWindow = async () => void closed++
    await one.enter("/quit")
    await waitFor(() => closed === 1, "the window closed")
    expect([one.ran, one.sent]).toEqual([[], []])
    delete one.app.native.closeWindow
    if (!home) w.end()
  }
})

test("what a command of H7's says shows in the chat it was asked in", async () => {
  const one = await world()
  one.answer = { handled: true, text: "H7 0.6.1\nSystem: macos" }
  await one.enter("/version")
  const notices = () => one.app.session.page!.transcript.items.flatMap((item) => (item.kind === "notice" ? [item.text] : []))
  await waitFor(() => notices().length > 0, "the words")
  expect(notices()).toEqual(["H7 0.6.1\nSystem: macos"])
  expect(one.sent).toEqual([])
})

test("on the home screen a plugin's command runs without a thread; one that fails says why and stays", async () => {
  const one = await world({ home: true })
  await one.enter("/usage")
  expect(one.ran).toEqual(["/usage  in /work/demo"])
  expect(one.app.composer.draft.text).toBe("")
  expect(one.app.session.info).toBeUndefined()
  one.answer = new Error("the plugin stopped")
  await one.enter("/usage 7d")
  expect(one.app.composer.draft.text).toBe("/usage 7d")
  expect(one.app.composer.said!.text).toBe("/usage failed: the plugin stopped")
  expect(one.sent).toEqual([])
})
