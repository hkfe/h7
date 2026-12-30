import { afterEach, expect, test } from "bun:test"

import { LiveCapabilities } from "@h7/client"

import { closeAll, flush, setup } from "./support"

afterEach(closeAll)

test("AttachInfo.features gate what the client shows", async () => {
  const { c } = await setup(["thread.v1", "catalog.v1"])
  expect(c.capabilities.has("thread.v1")).toBe(true)
  expect(c.capabilities.has("catalog.v1")).toBe(true)
  expect(c.capabilities.has("intents.v1")).toBe(false)
})

test("a plugin's capability comes when it starts and goes when it stops", async () => {
  const { gw, c } = await setup(["thread.v1"])
  const caps = new LiveCapabilities(c)
  const fired: string[][] = []
  caps.changed.connect((x) => fired.push([...x.ids]))
  await flush()
  expect(caps.has("plugin:chats.v1")).toBe(false)
  gw.set("h7://you/laptop/plugin/chats", "Plugin", "version", "1.0.0")
  gw.set("h7://you/laptop/plugin/chats", "Plugin", "capability", "plugin:chats.v1")
  await flush()
  expect(caps.has("plugin:chats.v1")).toBe(true)
  expect(caps.has("thread.v1")).toBe(true)
  gw.set("h7://you/laptop/plugin/chats", "Plugin", "capability", undefined)
  await flush()
  expect(caps.has("plugin:chats.v1")).toBe(false)
  expect(fired.map((ids) => ids.includes("plugin:chats.v1"))).toEqual([true, false])
  caps.close()
})
