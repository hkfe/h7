// @vitest-environment jsdom

import { render } from "solid-js/web"
import { afterEach, expect, it } from "vitest"

import { Connection } from "../../src/core/connection"
import { createCore } from "../../src/core/store"
import { FALLBACK } from "../../src/core/theme"
import { App } from "../../src/shell/App"
import { type Mock, startMock } from "../../mock/gateway"
import { socketsFor, until } from "../helpers"

let mock: Mock | undefined
let dispose: (() => void) | undefined
afterEach(async () => {
  dispose?.()
  await mock?.close()
  mock = dispose = undefined
  document.body.innerHTML = ""
})

it("draws the empty shell, themed, once connected", async () => {
  mock = await startMock({ script: { cwd: "/home/you/project" } })
  const connection = new Connection({ origin: `http://127.0.0.1:${mock.port}`, token: mock.token, socket: socketsFor(mock.port), fetch: globalThis.fetch })
  const core = createCore(connection)
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(() => <App core={core} />, root)
  await core.start()
  await until(() => core.status() === "open")
  expect(root.querySelector(".shell-side")).not.toBeNull()
  expect(root.textContent).toContain("No chats yet")
  expect(root.textContent).toContain("Start a chat")
  expect(root.textContent).toContain("/home/you/project")
  expect(root.textContent).toContain("Connected")
  expect(root.querySelector("textarea")).not.toBeNull()
  expect(document.documentElement.style.getPropertyValue("--h7-accent")).toBe(FALLBACK.accent)
  connection.close()
})

it("asks for the link when the token is refused", async () => {
  mock = await startMock()
  const core = createCore(new Connection({ origin: `http://127.0.0.1:${mock.port}`, token: "stale", socket: socketsFor(mock.port), fetch: globalThis.fetch }))
  const root = document.createElement("div")
  dispose = render(() => <App core={core} />, root)
  await core.start()
  expect(root.textContent).toContain("Open H7 from its link")
})
