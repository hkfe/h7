// `npm run dev:mock` with `?sdk` (dev/sdk.ts): the scenes' threads on H7
// 0.6 over the SDK's FakeGateway, their logs drawn, and what is written
// answered.

import { afterEach, expect, test } from "bun:test"

import { fill } from "../dev/scenes"
import { sdkLink } from "../dev/sdk"
import { App } from "../src/state/app"
import { waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

test("the scenes' threads are on H7 0.6 with their logs, and what is written there is answered", async () => {
  const mock = new MockServer()
  fill(mock)
  const { link, ids } = await sdkLink(mock)
  closers.push(() => link.close())
  const app = new App(link, noNative)
  await app.enter()
  await waitFor(() => app.sessions.length === mock.ids().length, "the threads")
  const [scene, thread] = [...ids].find(([id]) => mock.log(id).some((event) => event.kind === "text"))!
  await app.session.open({ session_id: thread, cwd: "/w", title: "" })
  const texts = () => app.session.page!.transcript.items.filter((item) => item.kind === "assistant").length
  await waitFor(() => texts() > 0, `the log of ${scene}`)
  const before = texts()
  app.composer.type("hello")
  await app.composer.enter()
  await waitFor(() => texts() > before, "the answer")
})
