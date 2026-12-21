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
  expect(root.querySelector('[role="status"]')?.textContent).toBe("Connected")
  expect(root.querySelector("textarea")?.placeholder).toBe("Message")
  // The thread title is the page's one h1; lane headings sit under it.
  expect([...root.querySelectorAll("h1")].map((h) => h.className)).toEqual(["shell-title"])
  expect(root.querySelector(".conv-start h2")?.textContent).toBe("Start a chat")
  expect(root.textContent).toContain("New chats start in")
  expect(root.textContent).not.toContain("Claude")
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

it("says why it is not connected, in the status itself", async () => {
  const fetch = (() => Promise.reject(new Error("gateway down"))) as unknown as typeof globalThis.fetch
  const connection = new Connection({ origin: "http://127.0.0.1:1", token: "t", fetch, retryMs: [10_000] })
  const core = createCore(connection, { root: { style: { setProperty: () => undefined } } })
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(() => <App core={core} />, root)
  await core.start()
  const status = root.querySelector('[role="status"]')
  expect(status?.textContent).toContain("Connecting")
  expect(status?.textContent).toContain("gateway down")
  connection.close()
})

it("opens and closes the folded sidebar from the header", async () => {
  const fetch = (() => Promise.reject(new Error("down"))) as unknown as typeof globalThis.fetch
  const connection = new Connection({ origin: "http://127.0.0.1:1", token: "t", fetch, retryMs: [10_000] })
  const core = createCore(connection, { root: { style: { setProperty: () => undefined } } })
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(() => <App core={core} />, root)
  const shell = root.querySelector(".shell")!
  const menu = root.querySelector<HTMLButtonElement>(".shell-menu")!
  expect(menu.getAttribute("aria-controls")).toBe("shell-side")
  expect(shell.getAttribute("data-side")).toBe("closed")
  menu.click()
  expect(shell.getAttribute("data-side")).toBe("open")
  expect(menu.getAttribute("aria-expanded")).toBe("true")
  shell.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  expect(shell.getAttribute("data-side")).toBe("closed")
  menu.click()
  root.querySelector<HTMLElement>(".shell-scrim")!.click()
  expect(shell.getAttribute("data-side")).toBe("closed")
  connection.close()
})
