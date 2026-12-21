// @vitest-environment jsdom

import { afterEach, expect, it } from "vitest"

import { MAX_NOTICES, TIMING } from "../../src/controls/state"
import { button, type Mounted, mount, until } from "./setup"

let app: Mounted | undefined
afterEach(async () => {
  await app?.close()
  app = undefined
  TIMING.noticeMs = { info: 6000, warn: 10000, error: 0 }
})

const notices = () => [...document.querySelectorAll<HTMLElement>(".ctl-notice")]
const texts = () => notices().map((n) => n.textContent)

it("shows the server's notices and toasts, by level", async () => {
  app = await mount()
  app.mock.push({ type: "ui", ui_id: "u1", piece: { kind: "notice", text: "Installed git", level: "info" } })
  await until(() => notices().length === 1)
  await new Promise((r) => setTimeout(r, TIMING.joinMs + 20))
  app.mock.push({ type: "ui", ui_id: "u2", piece: { kind: "notice", text: "Could not reach the registry", level: "error" } })
  await new Promise((r) => setTimeout(r, TIMING.joinMs + 20))
  app.mock.push({ type: "ui", ui_id: "u3", piece: { kind: "action", name: "toast", arg: "Copied" } })
  await until(() => notices().length === 3)
  expect(texts()[0]).toContain("Installed git")
  expect(notices()[1]!.dataset.level).toBe("error")
  expect(notices()[1]!.getAttribute("role")).toBe("alert")
  expect(texts()[2]).toContain("Copied")
  button(notices()[1]!, "×").click()
  expect(texts().some((t) => t?.includes("registry"))).toBe(false)
})

it("joins a command's lines into one notice", async () => {
  app = await mount()
  for (const [i, text] of ["plugins:", "  git 0.4.0", "  themes 0.4.0"].entries()) {
    app.mock.push({ type: "ui", ui_id: `u${i}`, piece: { kind: "notice", text, level: "info" } })
  }
  await until(() => (notices()[0]?.querySelectorAll("p").length ?? 0) === 3)
  expect(notices()).toHaveLength(1)
})

it("lets info go by itself and keeps errors", async () => {
  TIMING.noticeMs = { info: 30, warn: 30, error: 0 }
  app = await mount()
  app.mock.push({ type: "ui", ui_id: "u1", piece: { kind: "notice", text: "gone soon", level: "info" } })
  await until(() => notices().length === 1)
  await until(() => notices().length === 0)
  app.mock.push({ type: "ui", ui_id: "u2", piece: { kind: "notice", text: "stays", level: "error" } })
  await until(() => notices().length === 1)
  await new Promise((r) => setTimeout(r, 80))
  expect(texts()[0]).toContain("stays")
})

it("keeps at most a few notices", async () => {
  app = await mount()
  for (let i = 0; i < MAX_NOTICES + 3; i++) {
    app.mock.push({ type: "ui", ui_id: `u${i}`, piece: { kind: "notice", text: `n${i}`, level: i % 2 ? "warn" : "info" } })
  }
  await until(() => texts().some((t) => t?.includes(`n${MAX_NOTICES + 2}`)))
  expect(notices().length).toBeLessThanOrEqual(MAX_NOTICES)
})

it("shows the open thread's live notices, not the ones its transcript held", async () => {
  const session = { session_id: "s1", rev: 1, title: "t", pinned: false, cwd: "/p", mode: "default", busy: false, waiting: false, attached_clients: 0 }
  app = await mount({ threads: [{ session, transcript: [{ kind: "notice", text: "old news", level: "warn" }] }] })
  await app.core.open({ session_id: "s1" })
  await new Promise((r) => setTimeout(r, 30))
  expect(notices()).toHaveLength(0)
  app.mock.push({ type: "event", session_id: "s1", seq: 5, event: { kind: "notice", text: "rate limited, retrying", level: "warn" } })
  await until(() => notices().length === 1)
  expect(texts()[0]).toContain("rate limited")
  // Another thread's notice is not this page's.
  app.mock.push({ type: "event", session_id: "other", seq: 9, event: { kind: "notice", text: "elsewhere", level: "info" } })
  await new Promise((r) => setTimeout(r, 30))
  expect(texts().some((t) => t?.includes("elsewhere"))).toBe(false)
})

it("opens the session an action names", async () => {
  const session = { session_id: "s7", rev: 1, title: "t", pinned: false, cwd: "/p", mode: "default", busy: false, waiting: false, attached_clients: 0 }
  app = await mount({ threads: [{ session, transcript: [] }] })
  app.mock.push({ type: "ui", ui_id: "u1", piece: { kind: "action", name: "open_session", arg: "s7" } })
  await until(() => app!.core.thread()?.session.session_id === "s7")
})
