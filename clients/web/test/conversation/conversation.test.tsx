// @vitest-environment jsdom
// The conversation lane in the app shell, against the mock gateway: the
// thread list, the transcript and the composer, by mouse and keyboard.

import { render } from "solid-js/web"
import { afterEach, expect, it } from "vitest"

import { MAX_IMAGES, overMessage } from "../../src/conversation/Composer"
import { Markdown } from "../../src/conversation/Markdown"
import { Connection } from "../../src/core/connection"
import { createCore, type Core } from "../../src/core/store"
import { App } from "../../src/shell/App"
import { type Mock, type MockScript, startMock } from "../../mock/gateway"
import type { ClientMessage, Event } from "../../src/protocol"
import { socketsFor, until } from "../helpers"
import { CWD, SCRIPT, THREADS } from "./fixture"

let mock: Mock | undefined
let dispose: (() => void) | undefined
let connection: Connection | undefined

afterEach(async () => {
  connection?.close()
  dispose?.()
  await mock?.close()
  mock = dispose = connection = undefined
  document.body.innerHTML = ""
})

async function app(script: MockScript = SCRIPT, stepMs = 0): Promise<{ root: HTMLElement; core: Core; mock: Mock }> {
  mock = await startMock({ script: structuredClone(script), stepMs })
  connection = new Connection({ origin: `http://127.0.0.1:${mock.port}`, token: mock.token, socket: socketsFor(mock.port), fetch: globalThis.fetch })
  const core = createCore(connection)
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(() => <App core={core} />, root)
  await core.start()
  await until(() => core.status() === "open")
  return { root, core, mock }
}

const rows = (root: HTMLElement) => [...root.querySelectorAll<HTMLElement>(".conv-thread")]
const row = (root: HTMLElement, title: string) => rows(root).find((r) => r.textContent?.includes(title))!
const sent = <T extends ClientMessage["type"]>(m: Mock, type: T) => m.received.filter((x): x is Extract<ClientMessage, { type: T }> => x.type === type)

function key(target: Element, key: string, init: KeyboardEventInit = {}) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }))
}

function type(area: HTMLTextAreaElement, text: string) {
  area.value = text
  area.dispatchEvent(new InputEvent("input", { bubbles: true }))
}

it("lists the threads with what each is doing", async () => {
  const { root } = await app()
  await until(() => rows(root).length === 4)
  expect(row(root, "dark theme").textContent).toContain("Working")
  expect(row(root, "Release notes").textContent).toContain("Needs you")
  expect(row(root, "flaky reconnect").getAttribute("aria-selected")).toBe("false")
  expect(root.querySelector("[role=listbox]")?.getAttribute("aria-label")).toBe("Chats")
})

it("opens a thread and draws its messages, tools, diff and Markdown", async () => {
  const { root, core } = await app()
  await until(() => rows(root).length === 4)
  row(root, "flaky reconnect").click()
  await until(() => core.thread()?.session.session_id === "s1" && root.querySelectorAll(".conv-tool").length === 4)
  expect(row(root, "flaky reconnect").getAttribute("aria-selected")).toBe("true")
  expect(root.querySelector(".conv-user")?.textContent).toContain("fails about one run in five")
  expect(root.querySelector(".conv-thinking")?.textContent).toContain("Thought for 3.4s")
  // The thinking stays folded until asked.
  expect(root.querySelector(".conv-thinking-body")).toBeNull()
  // Tool rows: verb, target relative to the folder, outcome.
  const tools = [...root.querySelectorAll(".conv-tool")].map((t) => t.querySelector(".conv-tool-head")!.textContent)
  expect(tools[0]).toContain("Read")
  expect(tools[0]).toContain("clients/tui/test/reconnect.test.ts")
  expect(tools[0]).toContain("84 lines")
  expect(tools[2]).toContain("+2 \u22121")
  // A small edit shows its diff without opening.
  const diff = root.querySelector(".conv-diff")!
  expect(diff.querySelectorAll("[data-op=del]")).toHaveLength(1)
  expect(diff.querySelectorAll("[data-op=add]")).toHaveLength(2)
  // Markdown: a heading, code, a code block with its language.
  const answer = [...root.querySelectorAll(".conv-assistant")].pop()!
  expect(answer.querySelector("h4")?.textContent).toBe("What changed")
  expect(answer.querySelector("strong")?.textContent).toBe("100 ms")
  expect(answer.querySelector(".md-code .md-lang")?.textContent).toBe("ts")
  expect(root.querySelector(".conv-todos")?.textContent).toContain("3 of 3 done")
  expect(root.querySelector(".conv-turn")?.textContent).toBe("Worked for 48s")
})

it("opens a tool to show its input and folds long output", async () => {
  const { root, core } = await app()
  await core.open({ session_id: "s1" })
  await until(() => root.querySelectorAll(".conv-tool").length === 4)
  const run = [...root.querySelectorAll(".conv-tool")][3]!
  const head = run.querySelector<HTMLButtonElement>(".conv-tool-head")!
  expect(head.getAttribute("aria-expanded")).toBe("false")
  head.click()
  expect(head.getAttribute("aria-expanded")).toBe("true")
  const [input, output] = [...run.querySelectorAll("pre.conv-code")]
  expect(input!.textContent).toBe("npm test -- test/reconnect.test.ts")
  expect(output!.textContent!.split("\n")).toHaveLength(12)
  const more = run.querySelector<HTMLButtonElement>(".conv-more")!
  expect(more.textContent).toBe("Show all 18 lines")
  more.click()
  expect(run.querySelectorAll("pre.conv-code")[1]!.textContent!.split("\n")).toHaveLength(18)
})

it("sends with Enter, keeps Shift+Enter for a new line, and streams the reply", async () => {
  const { root, core, mock } = await app()
  await core.open({ session_id: "s4" })
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  type(area, "line one")
  key(area, "Enter", { shiftKey: true })
  expect(sent(mock, "session.send")).toHaveLength(0)
  type(area, "Ship it")
  key(area, "Enter")
  await until(() => sent(mock, "session.send").length === 1)
  expect(sent(mock, "session.send")[0]).toMatchObject({ session_id: "s4", text: "Ship it" })
  expect(area.value).toBe("")
  await until(() => root.textContent!.includes("You said: Ship it"))
  const users = [...root.querySelectorAll(".conv-user-body")].map((u) => u.textContent)
  expect(users).toContain("Ship it")
  expect([...root.querySelectorAll(".conv-tool-head")].pop()?.textContent).toContain("npm run build")
  await until(() => root.querySelector(".conv-working") === null)
})

it("reads a streamed reply out once, when it is complete, and never the clock", async () => {
  const { root, core } = await app(SCRIPT, 20)
  await core.open({ session_id: "s4" })
  const log = root.querySelector("[role=log]")!
  // The log is not a live region: its last block is redrawn on each piece.
  expect(log.getAttribute("aria-live")).toBe("off")
  const announcer = root.querySelector<HTMLElement>(".conv-transcript > .conv-sr")!
  expect(announcer.getAttribute("aria-live")).toBe("polite")
  // What was there when the thread opened is not read out.
  expect(announcer.textContent).toBe("")
  const heard: string[] = []
  const observer = new MutationObserver(() => {
    if (announcer.textContent) heard.push(announcer.textContent)
  })
  observer.observe(announcer, { childList: true, subtree: true, characterData: true })
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  type(area, "Build it")
  key(area, "Enter")
  await until(() => root.querySelector(".conv-working") !== null)
  // No live region inside the log, so the working line's clock is never announced.
  expect(log.querySelector("[role=status], [aria-live=polite], [aria-live=assertive]")).toBeNull()
  expect(root.querySelector(".conv-working-meta")?.getAttribute("aria-hidden") ?? "true").toBe("true")
  await until(() => heard.some((h) => h.includes("You said: Build it")))
  await until(() => root.querySelector(".conv-working") === null)
  await new Promise((r) => setTimeout(r, 20))
  observer.disconnect()
  // Each reply once, whole: the pieces "Running the " were never said.
  expect(heard.filter((h) => h.includes("Running the build."))).toHaveLength(1)
  expect(heard.some((h) => h === "Running the" || h.endsWith("Running the"))).toBe(false)
  expect(heard.filter((h) => h.includes("You said: Build it"))).toHaveLength(1)
  expect(heard[0]).toBe("Working")
})

it("keeps the thread list's rows, order and focus while threads work", async () => {
  const { root, mock } = await app()
  await until(() => rows(root).length === 4)
  const before = rows(root)
  const titles = before.map((r) => r.querySelector(".conv-thread-title")!.textContent)
  before[2]!.focus()
  expect(document.activeElement).toBe(before[2])
  // A working thread's record changes with each tool call, and its since_ms when it stops.
  const s2 = THREADS[1]!.session
  for (const [i, action] of ["Bash npm test", "Edit src/theme.ts", "Read README.md"].entries())
    mock.push({ type: "sessions_changed", sessions: [{ ...s2, rev: s2.rev + i + 1, action, since_ms: Date.now() }] })
  mock.push({ type: "sessions_changed", sessions: [{ ...s2, rev: s2.rev + 9, busy: false, since_ms: Date.now() }] })
  await until(() => row(root, "dark theme").textContent!.includes("New reply"))
  const after = rows(root)
  // The same elements, in the same order, and the focus where it was.
  expect(after.every((r, i) => r === before[i])).toBe(true)
  expect(after.map((r) => r.querySelector(".conv-thread-title")!.textContent)).toEqual(titles)
  expect(document.activeElement).toBe(before[2])
  expect(after.filter((r) => r.tabIndex === 0)).toEqual([before[2]])
})

it("starts a new chat with the first message", async () => {
  const { root, core, mock } = await app({ cwd: CWD })
  expect(root.textContent).toContain("Start a chat")
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  type(area, "hello")
  root.querySelector<HTMLFormElement>(".conv-composer")!.requestSubmit()
  await until(() => sent(mock, "session.send").length === 1)
  const open = sent(mock, "session.open")[0]!
  expect(open.session_id).toBeUndefined()
  expect(open.cwd).toBe(CWD)
  expect(core.thread()?.session.session_id).toBe(sent(mock, "session.send")[0]!.session_id)
})

function drop(target: Element, files: File[]) {
  const event = new Event("drop", { bubbles: true, cancelable: true })
  Object.defineProperty(event, "dataTransfer", { value: { files } })
  target.dispatchEvent(event)
}

const png = (name: string, size: number) => new File([new Uint8Array(size)], name, { type: "image/png" })

it("keeps a message's images under the gateway's 16 MiB line, and says why", async () => {
  const { root, mock } = await app({ cwd: CWD })
  const form = root.querySelector<HTMLFormElement>(".conv-composer")!
  const shown = () => [...root.querySelectorAll(".conv-image-name")].map((n) => n.textContent)
  // Three 5 MB images would be about 20 MiB of base64: the third is refused, by name, with the reason.
  drop(form, [png("a.png", 5 * 1024 * 1024), png("b.png", 5 * 1024 * 1024), png("c.png", 5 * 1024 * 1024)])
  await until(() => root.querySelector(".conv-error") !== null)
  expect(shown()).toEqual(["a.png", "b.png"])
  expect(root.querySelector(".conv-error")!.textContent).toContain("c.png was not added")
  expect(root.querySelector(".conv-error")!.textContent).toContain("together")
  // What is kept goes, whole, in one message the gateway takes.
  form.requestSubmit()
  await until(() => sent(mock, "session.send").length === 1)
  const message = sent(mock, "session.send")[0]!
  expect(message.attachments).toHaveLength(2)
  expect(new TextEncoder().encode(JSON.stringify(message)).length).toBeLessThan(16 * 1024 * 1024)
})

it("caps the number of images on a message", async () => {
  const { root } = await app({ cwd: CWD })
  const form = root.querySelector<HTMLFormElement>(".conv-composer")!
  drop(form, Array.from({ length: MAX_IMAGES + 2 }, (_, i) => png(`${i}.png`, 64)))
  await until(() => root.querySelectorAll(".conv-image-name").length === MAX_IMAGES && root.querySelector(".conv-error") !== null)
  expect(root.querySelector(".conv-error")!.textContent).toContain(`at most ${MAX_IMAGES} images`)
})

it("refuses to send a message over the line, and keeps it", async () => {
  const { root, mock } = await app({ cwd: CWD })
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  const text = "x".repeat(16 * 1024 * 1024)
  expect(overMessage(text, [])).toContain("too large")
  expect(overMessage("hello", [])).toBeUndefined()
  type(area, text)
  root.querySelector<HTMLFormElement>(".conv-composer")!.requestSubmit()
  await until(() => root.querySelector(".conv-error") !== null)
  expect(root.querySelector(".conv-error")!.textContent).toContain("too large to send")
  expect(area.value.length).toBe(text.length)
  expect(sent(mock, "session.send")).toEqual([])
})

it("queues a message while a turn runs and stops the turn with Esc", async () => {
  const { root, core, mock } = await app(SCRIPT, 40)
  await core.open({ session_id: "s2" })
  await until(() => root.querySelector(".conv-working") !== null)
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  expect(area.placeholder).toBe("Queue a message for after this turn")
  expect(root.querySelector(".conv-send")?.textContent).toBe("Queue")
  key(area, "Escape")
  await until(() => sent(mock, "session.interrupt").length === 1)
  expect(sent(mock, "session.interrupt")[0]!.session_id).toBe("s2")
  root.querySelector<HTMLButtonElement>(".conv-stop")!.click()
  await until(() => sent(mock, "session.interrupt").length === 2)
})

it("shows a message sent during a turn as queued until the server plays it", async () => {
  const { root, core, mock } = await app(SCRIPT, 40)
  await core.open({ session_id: "s2" })
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  await until(() => root.querySelector(".conv-working") !== null)
  type(area, "and add a test")
  key(area, "Enter")
  await until(() => sent(mock, "session.send").length === 1)
  await until(() => root.querySelector(".conv-user.is-queued") !== null)
  expect(root.querySelector(".conv-queued-tag")?.textContent).toBe("Queued, sends when this turn ends")
  // The turn ends: the server sends it, and its user event takes the queued row's place.
  mock.emit("s2", { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 9000, context_used: 0, context_window: 200_000 })
  await until(() => root.querySelector(".conv-user.is-queued") === null)
  expect([...root.querySelectorAll(".conv-user-body")].map((u) => u.textContent)).toContain("and add a test")
})

/** Opens the busy s2 and queues `text` behind its turn. */
async function queue(text: string) {
  const it = await app(SCRIPT, 40)
  await it.core.open({ session_id: "s2" })
  await until(() => it.root.querySelector(".conv-working") !== null)
  const area = it.root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  type(area, text)
  key(area, "Enter")
  await until(() => it.root.querySelector(".conv-user.is-queued") !== null && sent(it.mock, "session.send").length === 1)
  return it
}

const turnEnded: Extract<Event, { kind: "turn_ended" }> = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 9000, context_used: 0, context_window: 200_000 }

it("drops a queued message when Claude stops before sending it", async () => {
  const { root, mock } = await queue("then the docs")
  // Claude ends mid-turn: the server drops its queue and sends nothing.
  mock.emit("s2", { kind: "ended", reason: "claude exited" })
  await until(() => root.querySelector(".conv-user.is-queued") === null)
  expect([...root.querySelectorAll(".conv-user-body")].map((u) => u.textContent)).not.toContain("then the docs")
})

it("drops a queued message the server could not send after the turn", async () => {
  const { root, mock } = await queue("then the docs")
  mock.emit("s2", turnEnded, { failSend: true })
  await until(() => root.querySelector(".conv-user.is-queued") === null)
  expect(root.querySelector(".conv-working")).toBeNull()
})

it("keeps the second queued message while the first one's turn runs", async () => {
  const { root, mock } = await queue("first")
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  type(area, "second")
  key(area, "Enter")
  await until(() => root.querySelectorAll(".conv-user.is-queued").length === 2 && sent(mock, "session.send").length === 2)
  mock.emit("s2", turnEnded)
  await until(() => root.querySelectorAll(".conv-user.is-queued").length === 1)
  expect(root.querySelector(".conv-user.is-queued .conv-user-body")?.textContent).toBe("second")
  // The first one's reply plays out, and its end sends the second.
  await until(() => root.querySelectorAll(".conv-user.is-queued").length === 0, 5000)
  await until(() => root.textContent!.includes("You said: second"), 5000)
})

it("clears a queued copy the server played while another thread was open", async () => {
  const { root, core, mock } = await queue("first")
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  type(area, "second")
  key(area, "Enter")
  await until(() => root.querySelectorAll(".conv-user.is-queued").length === 2 && sent(mock, "session.send").length === 2)
  await core.open({ session_id: "s1" })
  await until(() => core.thread()?.session.session_id === "s1")
  // Away from s2, its turn ends and the server sends "first", whose
  // reply runs until it stops at its approval.
  mock.emit("s2", turnEnded)
  await new Promise((r) => setTimeout(r, 300))
  await core.open({ session_id: "s2" })
  await until(() => core.thread()?.session.session_id === "s2" && root.querySelector(".conv-working") !== null)
  const bodies = () => [...root.querySelectorAll(".conv-user-body")].map((u) => u.textContent)
  await until(() => root.querySelectorAll(".conv-user.is-queued").length === 1)
  expect(root.querySelector(".conv-user.is-queued .conv-user-body")?.textContent).toBe("second")
  expect(bodies().filter((t) => t === "first")).toHaveLength(1)
  expect(bodies().filter((t) => t === "second")).toHaveLength(1)
})

it("renames the open thread with F2 through the server's /rename", async () => {
  const { root, core, mock } = await app()
  await until(() => rows(root).length === 4)
  await core.open({ session_id: "s1" })
  const open = row(root, "flaky reconnect")
  key(open, "F2")
  const input = root.querySelector<HTMLInputElement>(".conv-rename")!
  expect(input.value).toBe("Fix the flaky reconnect test")
  input.value = "Reconnect race"
  key(input, "Enter")
  await until(() => sent(mock, "command.run").some((c) => c.name === "rename"))
  expect(sent(mock, "command.run").find((c) => c.name === "rename")).toMatchObject({ session_id: "s1", args: "Reconnect race", cwd: CWD })
  // The mock has no chats plugin: the page says so.
  await until(() => root.querySelector(".conv-error") !== null)
  expect(root.querySelector(".conv-error")?.textContent).toContain("no /rename")
  // The server's rename comes back as a changed record.
  mock.push({ type: "sessions_changed", sessions: [{ ...THREADS[0]!.session, name: "Reconnect race", title: "Reconnect race" }] })
  await until(() => row(root, "Reconnect race") !== undefined)
})

it("keeps a rename on the thread it began on", async () => {
  const { root, core, mock } = await app()
  await until(() => rows(root).length === 4)
  await core.open({ session_id: "s1" })
  key(row(root, "flaky reconnect"), "F2")
  const input = root.querySelector<HTMLInputElement>(".conv-rename")!
  input.focus()
  input.value = "Reconnect race"
  // Alt+Down inside the rename box is the box's, not the page's.
  key(input, "ArrowDown", { altKey: true })
  await new Promise((r) => setTimeout(r, 50))
  expect(core.thread()?.session.session_id).toBe("s1")
  expect(root.querySelector(".conv-rename")).toBe(input)
  // Another thread opens anyway: the box stays on s1's row (the new open
  // thread gets none), and finishing it renames s1, not the open thread.
  await core.open({ session_id: "s3" })
  const s1Row = input.closest(".conv-thread")!
  await until(() => s1Row.getAttribute("aria-selected") === "false")
  expect(root.querySelectorAll(".conv-rename")).toHaveLength(1)
  expect(s1Row.contains(input)).toBe(true)
  input.dispatchEvent(new FocusEvent("blur"))
  await until(() => sent(mock, "command.run").some((c) => c.name === "rename"))
  expect(sent(mock, "command.run").find((c) => c.name === "rename")).toMatchObject({ session_id: "s1", args: "Reconnect race" })
  expect(root.querySelector(".conv-rename")).toBeNull()
})

it("moves through the list with the keyboard and opens with Enter", async () => {
  const { root, core } = await app()
  await until(() => rows(root).length === 4)
  const list = rows(root)
  expect(list.filter((r) => r.tabIndex === 0)).toHaveLength(1)
  list[0]!.focus()
  key(list[0]!, "ArrowDown")
  expect(document.activeElement).toBe(list[1])
  key(list[1]!, "Enter")
  await until(() => core.thread()?.session.session_id === "s1")
  // Alt+ArrowDown: the next thread, from anywhere.
  key(document.body, "ArrowDown", { altKey: true })
  await until(() => core.thread()?.session.session_id === "s3")
  // Alt+N: a new chat (the empty thread).
  key(document.body, "n", { altKey: true })
  await until(() => core.thread() === undefined)
})

it("marks a thread that finished in the background as having news", async () => {
  const { root, core, mock } = await app()
  await core.open({ session_id: "s1" })
  await until(() => rows(root).length === 4)
  mock.push({ type: "sessions_changed", sessions: [{ ...THREADS[1]!.session, busy: false }] })
  await until(() => row(root, "dark theme").textContent!.includes("New reply"))
  await core.open({ session_id: "s2" })
  await until(() => !row(root, "dark theme").textContent!.includes("New reply"))
})

it("lists stored chats of the folder and opens one by its chat id", async () => {
  const { root, core, mock } = await app()
  await until(() => rows(root).length === 4)
  mock.push({ type: "chats_changed", chat: { id: "old-chat", title: "Port the installer to Rust", cwd: CWD, updated_at: Date.now() - 86400_000 * 3, pinned: false } })
  await until(() => row(root, "Port the installer") !== undefined)
  row(root, "Port the installer").click()
  await until(() => sent(mock, "session.open").some((m) => m.chat_id === "old-chat"))
  // The mock has no such chat: the page says it could not open it.
  await until(() => root.querySelector(".conv-error") !== null)
  expect(core.thread()).toBeUndefined()
})

it("offers the slash commands and completes one with Tab", async () => {
  const { root, core } = await app()
  await core.open({ session_id: "s1" })
  const area = root.querySelector<HTMLTextAreaElement>(".conv-composer textarea")!
  await until(() => {
    type(area, "/mo")
    return root.querySelector(".conv-menu") !== null
  })
  expect(root.querySelector(".conv-menu")?.textContent).toContain("/model")
  key(area, "Tab")
  expect(area.value).toBe("/model ")
  expect(root.querySelector(".conv-menu")).toBeNull()
})

it("draws character references as their characters, and code as written", () => {
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(
    () => (
      <Markdown
        text={
          "a &#38; b &amp; c & d &lt;x&gt; &copy; &#x41; &#0; &notaname; &amp;lt; **&quot;q&quot;** `x &amp; y` " +
          '[l &amp; m](https://e.example/?a=1&amp;b=2 "t &amp; u") [x](javascript&#58;alert(1))\n\n```\n&amp;\n```'
        }
      />
    ),
    root,
  )
  const p = root.querySelector("p")!
  expect(p.textContent).toContain('a & b & c & d <x> \u00a9 A \ufffd &notaname; &lt; "q" x &amp; y l & m x')
  const links = [...root.querySelectorAll("a")]
  expect(links.map((a) => a.getAttribute("href"))).toEqual(["https://e.example/?a=1&b=2"])
  expect(links[0]!.getAttribute("title")).toBe("t & u")
  expect(root.querySelector("pre code")!.textContent).toBe("&amp;")
})

it("draws Markdown as nodes: no raw HTML, no unsafe links", () => {
  const root = document.createElement("div")
  document.body.append(root)
  dispose = render(
    () => <Markdown text={'<img src=x onerror="alert(1)"> [bad](javascript:alert(1)) [good](https://example.com) <b>bold</b>\n\n- [x] done'} />,
    root,
  )
  expect(root.querySelector("img")).toBeNull()
  expect(root.querySelector("b")).toBeNull()
  expect(root.textContent).toContain("<b>bold</b>")
  const links = [...root.querySelectorAll("a")]
  expect(links.map((a) => a.getAttribute("href"))).toEqual(["https://example.com"])
  expect(links[0]!.getAttribute("rel")).toBe("noopener noreferrer")
  expect(root.querySelector("input[type=checkbox]")?.hasAttribute("checked") || (root.querySelector("input[type=checkbox]") as HTMLInputElement).checked).toBe(true)
})
