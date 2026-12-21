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
  expect(root.querySelector("textarea")?.placeholder).toBe("Start a new chat")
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
  const side = root.querySelector<HTMLElement>("#shell-side")!
  const main = root.querySelector<HTMLElement>(".shell-main")!
  expect(main.hasAttribute("inert")).toBe(false)
  menu.click()
  expect(shell.getAttribute("data-side")).toBe("open")
  expect(menu.getAttribute("aria-expanded")).toBe("true")
  // Opening moves focus into the sidebar, and the conversation behind it is inert.
  expect(side.contains(document.activeElement)).toBe(true)
  // Its first enabled control; before the connection opens none is enabled, so the sidebar itself.
  expect(document.activeElement).toBe(side.querySelector("button:not([disabled]), [href], input:not([disabled])") ?? side)
  expect(main.hasAttribute("inert")).toBe(true)
  shell.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  expect(shell.getAttribute("data-side")).toBe("closed")
  // Closing gives focus back to the button.
  expect(document.activeElement).toBe(menu)
  expect(main.hasAttribute("inert")).toBe(false)
  menu.click()
  expect(side.contains(document.activeElement)).toBe(true)
  root.querySelector<HTMLElement>(".shell-scrim")!.click()
  expect(shell.getAttribute("data-side")).toBe("closed")
  expect(document.activeElement).toBe(menu)
  connection.close()
})

it("shows the connection in the header too, and announces it once", async () => {
  const fetch = (() => Promise.reject(new Error("gateway down"))) as unknown as typeof globalThis.fetch
  const connection = new Connection({ origin: "http://127.0.0.1:1", token: "t", fetch, retryMs: [10_000] })
  const core = createCore(connection, { root: { style: { setProperty: () => undefined } } })
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(() => <App core={core} />, root)
  await core.start()
  // The header's copy (shown below 720px, where the sidebar is folded away) has the dot and the label.
  const head = root.querySelector<HTMLElement>(".shell-head .shell-conn")!
  expect(head.querySelector(".shell-dot")).not.toBeNull()
  expect(head.textContent).toBe("Connecting")
  expect(head.getAttribute("data-status")).toBe("connecting")
  // One live region, outside the sidebar (so a folded sidebar does not silence it); the visible copies are hidden from it.
  const live = root.querySelectorAll('[role="status"]')
  expect(live.length).toBe(1)
  expect(root.querySelector("#shell-side")!.contains(live[0]!)).toBe(false)
  for (const copy of root.querySelectorAll(".shell-conn")) expect(copy.getAttribute("aria-hidden")).toBe("true")
  connection.close()
})

it("titles the header from the server's latest word on the open thread, never blank", async () => {
  const session = { session_id: "s1", rev: 1, chat_id: "c1", title: "", pinned: false, cwd: "/p", mode: "default", busy: false, waiting: false, attached_clients: 0 }
  mock = await startMock({ script: { cwd: "/p", threads: [{ session, transcript: [] }] } })
  const connection = new Connection({ origin: `http://127.0.0.1:${mock.port}`, token: mock.token, socket: socketsFor(mock.port), fetch: globalThis.fetch })
  const core = createCore(connection)
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(() => <App core={core} />, root)
  await core.start()
  await until(() => core.status() === "open")
  await core.open({ session_id: "s1" })
  const title = () => root.querySelector("h1.shell-title")?.textContent
  // A thread with no title yet: "New chat", not an empty heading.
  expect(title()).toBe("New chat")
  // Its title arrives later, in sessions_changed.
  mock.push({ type: "sessions_changed", sessions: [{ ...session, rev: 2, title: "Tidy greet.py" }], full: false })
  await until(() => title() === "Tidy greet.py")
  mock.push({ type: "sessions_changed", sessions: [{ ...session, rev: 3, title: "Tidy greet.py", name: "  Greeting  " }], full: false })
  await until(() => title() === "Greeting")
  connection.close()
})
