import { afterEach, expect, test } from "bun:test"
import type { RGBA } from "@opentui/core"
import { testRender } from "@opentui/solid"

import { ctrl, key } from "../src/input/key"
import { duration } from "../src/state/picker"
import { Reveal } from "../src/ui/reveal"
import { frameText, screen } from "../src/ui/screen"
import { Scroll } from "../src/ui/scroll"
import { spinnerFrame, workingLine } from "../src/ui/spinner"
import { palette } from "../src/ui/theme"
import { Window } from "../src/ui/window"
import { plain, width } from "../src/view/text"
import { demo, press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

/** `#rrggbb` of a captured colour. */
const hex = (c: RGBA) => `#${c.toInts().slice(0, 3).map((n) => n.toString(16).padStart(2, "0")).join("")}`

/** The whole window as text. */
const shown = (w: World, columns: number, rows: number) => frameText(screen(w.app, columns, rows))

async function pong(w: World) {
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  await waitFor(() => w.turns() === 1 && !w.app.session?.busy, "the turn")
}

/** `n` short answers, to fill the chat. */
function fill(w: World, n: number, from = 0) {
  for (let i = from; i < from + n; i++) {
    w.app.transcript.apply({ kind: "user", text: `question ${i}` })
    w.app.transcript.apply({ kind: "text", text: `answer ${i}` })
  }
}

/** The rows of the input box: from its top border to its bottom border. */
const inputBox = (rows: string[]) => {
  const top = rows.findLastIndex((r) => r.trimStart().startsWith("╭"))
  return rows.slice(top, rows.findIndex((r, i) => i > top && r.trimStart().startsWith("╰")) + 1)
}

test("the window: a top bar with only h7, the chat, and the input box; no hint bar", async () => {
  w = await world()
  await pong(w)
  const rows = shown(w, 100, 18)
  expect(rows.length).toBe(18)
  for (const row of rows) expect(width(row)).toBeLessThanOrEqual(100)
  expect(rows[0]).toBe("  h7")
  // A short chat sits at the bottom, over the input.
  for (const row of rows.slice(1, 6)) expect(row).toBe("")
  expect(rows[6]).toBe("  ▌ you")
  expect(rows[7]).toBe("  ▌ Reply with exactly: pong")
  expect(rows[9]).toBe("  ◆ h7")
  expect(rows[10]).toBe("    pong")
  const box = inputBox(rows)
  expect(box).toEqual([`  ╭${"─".repeat(94)}╮`, `  │ › Ask anything…${" ".repeat(78)}│`, `  ╰${"─".repeat(94)}╯`])
  // Under the input, a quiet last row; no hints.
  expect(rows[17]).toBe("")
  expect(rows.join("\n")).not.toContain("ctrl+c")
  // The model, mode, context and cost are left to plugins.
  expect(rows[0]).not.toContain("claude-fable")
})

test("plugin segments go on the right of the top bar, in order of their keys", async () => {
  w = await world()
  w.app.segments.set("model.luau", { text: "opus 5.5" })
  w.app.segments.set("context.luau", { text: "12% context" })
  w.app.segments.set("cost.luau", { text: "$0.04" })
  const bar = shown(w, 80, 20)[0]!
  expect(bar).toStartWith("  h7 ")
  expect(bar).toEndWith("12% context  ·  $0.04  ·  opus 5.5")
  expect(width(bar)).toBe(78)
  // Too narrow for all: the first ones go.
  const narrow = shown(w, 34, 20)[0]!
  expect(narrow).toEndWith("$0.04  ·  opus 5.5")
  expect(narrow).not.toContain("context")
})

test("the content is one centred column on wide windows", async () => {
  w = await world()
  fill(w, 1)
  const s = screen(w.app, 160, 30)
  expect(s.width).toBe(100)
  expect(s.left).toBe(30)
  expect(frameText(s)[0]).toBe(`${" ".repeat(30)}h7`)
})

test("the layout fits at 120x35, 80x24 and 50x12", async () => {
  w = await world()
  fill(w, 3)
  for (const [columns, rows] of [
    [120, 35],
    [80, 24],
    [50, 12],
  ] as const) {
    const s = screen(w.app, columns, rows)
    const text = frameText(s)
    expect(text.length).toBe(rows)
    expect(text[0]!.trim()).toBe("h7")
    const box = inputBox(text)
    expect(box.length).toBe(3)
    expect(box[1]).toContain("│ › Ask anything…")
    for (const row of text) expect(width(row)).toBeLessThanOrEqual(columns)
    const boxRow = text.indexOf(box[1]!)
    expect(s.cursor).toEqual([s.left + 4, boxRow])
  }
  // Tiny windows still draw, without throwing.
  for (const [columns, rows] of [
    [20, 6],
    [12, 3],
  ] as const) {
    const text = frameText(screen(w.app, columns, rows))
    expect(text.length).toBe(rows)
    for (const row of text) expect(width(row)).toBeLessThanOrEqual(columns)
  }
})

test("the moment a message is sent, a working line shows with a spinner and the time", async () => {
  w = await world()
  type(w.app, "Read the file")
  press(w.app, "enter")
  // Before the server answers.
  expect(w.app.workingFor()).toBeDefined()
  let rows = shown(w, 120, 24)
  const line = rows.find((r) => r.includes("esc to interrupt"))
  expect(line).toMatch(/^ {12}[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] Thinking… \d+s · esc to interrupt$/)
  // The answer's label is there already, so nothing moves when the answer comes.
  expect(rows.some((r) => r.trim() === "◆ h7")).toBe(true)
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "tool"), "the tool")
  rows = shown(w, 120, 24)
  // A running tool names what it runs; a finished one has its check.
  expect(rows.some((r) => /Running echo hello… \d+s/.test(r) || /✓ Ran echo hello/.test(r))).toBe(true)
  await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
  rows = shown(w, 120, 24)
  expect(rows.join("\n")).not.toContain("esc to interrupt")
  expect(plain(workingLine({ kind: "working", text: "Running cargo test" }, 12_400))).toBe(
    "⠃ Running cargo test… 12s · esc to interrupt".replace("⠃", spinnerFrame(12_400)),
  )
  expect(plain(workingLine({ kind: "waiting" }, 1000))).toBe("◆ Waiting for you")
  expect(duration(185_000)).toBe("3m 05s")
  expect(duration(3_723_000)).toBe("1h 02m 03s")
})

test("the spinner turns", () => {
  expect(spinnerFrame(0)).toBe("⠋")
  expect(spinnerFrame(80)).toBe("⠙")
  expect(spinnerFrame(800)).toBe("⠋")
})

test("waiting for an approval says so on the working line", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  expect(shown(w, 80, 30).some((r) => r.trim() === "◆ Waiting for you")).toBe(true)
})

test("an empty chat shows the home screen: folder, recent chats, input and keys", async () => {
  w = await world()
  await waitFor(() => w.app.recent.length > 0, "the recent chats")
  let rows = shown(w, 80, 24)
  const at = rows.findIndex((r) => r.includes("h7  ·  /work/demo"))
  expect(at).toBeGreaterThan(2)
  expect(rows[at + 2]!.trim()).toBe("Recent")
  expect(rows[at + 3]).toMatch(/^\s+Earlier question\s+(\d+[mhdw]|now|yesterday)$/)
  // Only this folder's chats.
  expect(rows.join("\n")).not.toContain("Plan the release")
  const box = inputBox(rows)
  expect(box[1]).toContain("│ › Ask anything…")
  const keys = rows[rows.indexOf(box[2]!) + 1]!
  expect(keys).toContain("/  commands")
  expect(keys).toContain("ctrl+r  chats")
  // Centred: the block sits in the middle of the window, not at the left.
  expect(rows[at]!.indexOf("h7")).toBeGreaterThan(5)
  const s = screen(w.app, 80, 24)
  expect(s.cursor![1]).toBe(rows.indexOf(box[1]!))

  // Up picks a recent chat; typing goes to the input; Enter opens a picked one.
  press(w.app, "up")
  expect(w.app.recentSelected).toBe(0)
  rows = shown(w, 80, 24)
  expect(rows[at + 3]).toMatch(/› Earlier question/)
  expect(screen(w.app, 80, 24).cursor).toBeUndefined()
  type(w.app, "x")
  expect(w.app.recentSelected).toBeUndefined()
  expect(w.app.composer.text()).toBe("x")
  w.app.composer.clear()
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w.app.session?.chat_id === "chat-1", "the chat")
  expect(w.app.isHome()).toBe(false)
  expect(shown(w, 80, 24).join("\n")).toContain("What is in this folder?")
})

test("the input grows to eight rows, then scrolls", async () => {
  w = await world()
  fill(w, 1)
  w.app.paste("one\ntwo\nthree")
  let rows = shown(w, 40, 24)
  let box = inputBox(rows)
  expect(box.slice(1, 4)).toEqual(["  │ › one                            │", "  │   two                            │", "  │   three                          │"])
  expect(screen(w.app, 40, 24).cursor).toEqual([11, rows.indexOf(box[3]!)])
  w.app.composer.clear()
  w.app.paste(Array.from({ length: 10 }, (_, i) => `l${i}`).join("\n"))
  rows = shown(w, 40, 24)
  box = inputBox(rows)
  expect(box.length).toBe(10)
  expect(box[8]).toContain("l9")
})

test("the chat follows new output and keeps its place when scrolled up", async () => {
  w = await world()
  fill(w, 20)
  const last = (rows: string[]) => rows[rows.indexOf(inputBox(rows)[0]!) - 3]!
  let rows = shown(w, 60, 20)
  expect(rows.join("\n")).toContain("answer 19")
  expect(w.app.scroll.following).toBe(true)

  press(w.app, "pageup")
  rows = shown(w, 60, 20)
  expect(w.app.scroll.following).toBe(false)
  expect(rows.join("\n")).not.toContain("answer 19")
  expect(last(rows)).toContain("↓ more below")
  const before = rows.slice(2, 10)

  // New output does not move the view, and says it came.
  fill(w, 2, 20)
  rows = shown(w, 60, 20)
  expect(rows.slice(2, 10)).toEqual(before)
  expect(last(rows)).toContain("↓ new messages")

  // Scrolling back down follows again.
  for (let i = 0; i < 4; i++) press(w.app, "pagedown")
  rows = shown(w, 60, 20)
  expect(w.app.scroll.following).toBe(true)
  expect(rows.join("\n")).toContain("answer 21")
  expect(rows.join("\n")).not.toContain("↓")
})

test("ctrl+up and ctrl+down scroll by rows, ctrl+end goes back down, sending follows", async () => {
  w = await world()
  fill(w, 20)
  shown(w, 60, 14)
  press(w.app, key("up", { ctrl: true }))
  expect(w.app.scroll.following).toBe(false)
  press(w.app, key("down", { ctrl: true }))
  shown(w, 60, 14)
  expect(w.app.scroll.following).toBe(true)
  press(w.app, "pageup")
  press(w.app, key("end", { ctrl: true }))
  expect(w.app.scroll.following).toBe(true)
  press(w.app, "pageup")
  type(w.app, "Reply with exactly: pong")
  press(w.app, "enter")
  expect(w.app.scroll.following).toBe(true)
})

test("the wheel eases: part of a notch at once, the rest over the next frames", () => {
  const scroll = new Scroll()
  scroll.window(100, 20)
  scroll.ease(-3)
  expect(scroll.following).toBe(false)
  expect(scroll.window(100, 20)).toBe(78)
  expect(scroll.easing).toBe(true)
  expect(scroll.step()).toBe(false)
  expect(scroll.window(100, 20)).toBe(77)
  expect(scroll.easing).toBe(false)
  // Back down to the bottom: following again, nothing left to ease.
  scroll.ease(10)
  while (scroll.step());
  expect(scroll.following).toBe(true)
})

test("streamed text comes out at an even pace and catches up within ~150 ms", () => {
  const reveal = new Reveal()
  const item = {}
  reveal.start(item, 0)
  const text = "x".repeat(400)
  // A burst of 400 characters: some at once, most within 150 ms, all soon after.
  expect(reveal.shown(item, text, 16).length).toBeGreaterThan(20)
  expect(reveal.shown(item, text, 16).length).toBeLessThan(400)
  expect(reveal.shown(item, text, 150).length).toBeGreaterThan(370)
  expect(reveal.shown(item, text, 400)).toBe(text)
  expect(reveal.behind(item, text)).toBe(false)
  // Answers never started (a stored chat) show whole.
  expect(reveal.shown({}, text, 0)).toBe(text)
  // Never half a surrogate pair.
  const emoji = new Reveal()
  emoji.start(item, 0)
  expect(emoji.shown(item, "😀😀😀😀", 3).length % 2).toBe(0)
})

test("ctrl+o unfolds every tool, and again folds them", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 3" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n", is_error: false })
  expect(shown(w, 60, 14).join("\n")).toContain("✓ Ran seq 3 · 3 lines")
  expect(shown(w, 60, 14).join("\n")).not.toContain("│ 3")
  press(w.app, ctrl("o"))
  expect(shown(w, 60, 14).join("\n")).toContain("│ 3")
  press(w.app, ctrl("o"))
  expect(shown(w, 60, 14).join("\n")).not.toContain("│ 3")
})

test("an approval opens as a popup over the chat, just above the input", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  const rows = shown(w, 80, 24)
  const top = rows.findIndex((r) => r.startsWith("  ╭─ Allow Write? "))
  expect(top).toBeGreaterThan(0)
  expect(rows[top]).toEndWith("╮")
  expect(rows[top + 1]).toStartWith("  │ probe.txt")
  expect(rows.slice(top).join("\n")).toContain("│ › Yes, allow (y)")
  expect(rows.slice(top).join("\n")).toContain("No, deny (n)")
  const bottom = rows.findIndex((r) => r.startsWith("  ╰─ up/down select · enter confirm"))
  expect(bottom).toBeGreaterThan(top)
  // Under it, the working line stays in view, then the input.
  expect(rows[bottom + 1]!.trim()).toBe("◆ Waiting for you")
  expect(rows[bottom + 3]).toStartWith("  ╭──")
  expect(rows[bottom + 4]).toStartWith("  │ › Answer above first")
  expect(screen(w.app, 80, 24).cursor).toBeUndefined()
  // Over the chat: the input stays where it was.
  const without = screen(w.app, 80, 24)
  expect(without.bottom.length).toBe(6)
})

test("the menu and the chat picker open as popups", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/res")
  let all = shown(w, 80, 24).join("\n")
  expect(all).toContain("╭─ Commands ")
  expect(all).toContain("│ › /resume")
  expect(all).toContain("Open another chat")
  expect(all).toContain("╰─ up/down select · tab complete · enter run · esc close")
  w.app.composer.clear()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  const s = screen(w.app, 80, 24)
  all = frameText(s).join("\n")
  expect(all).toContain("╭─ Resume a chat ")
  expect(all).toContain("│ › type to filter")
  expect(all).toMatch(/Earlier question\s+here\s+\S+\s+│/)
  expect(all).toMatch(/Plan the release\s+other\s+\S+\s+│/)
  // The cursor sits in the filter.
  const row = frameText(s)[s.cursor![1]]!
  expect(row).toContain("type to filter")
  expect(s.cursor![0]).toBe(6)
})

test("menu rows say where each command comes from, on the right", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  fill(w, 1)
  type(w.app, "/")
  let rows = shown(w, 80, 30)
  const row = (name: string) => rows.find((r) => r.includes(` /${name} `)) ?? ""
  expect(row("clear")).toEndWith("h7 · runs │")
  type(w.app, "d")
  rows = shown(w, 80, 30)
  expect(row("deploy")).toContain("› /deploy")
  expect(row("deploy")).toEndWith("project │")
  w.app.composer.set("/h")
  rows = shown(w, 80, 30)
  expect(rows.some((r) => r.includes("/hello") && r.endsWith("script · hello.luau │"))).toBe(true)
})

test("help lists the keys, then commands grouped by where they come from", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.app.help()
  const rows = shown(w, 120, 80).map((r) => r.replace(/^ {10}/, ""))
  const at = (text: string) => rows.indexOf(text)
  expect(at("Keys")).toBeGreaterThan(0)
  expect(rows.some((r) => r.includes("shift+enter, ctrl+j") && r.includes("new line"))).toBe(true)
  expect(at("h7")).toBeLessThan(at("script"))
  expect(at("script")).toBeLessThan(at("skill"))
  expect(at("skill")).toBeLessThan(at("project"))
  expect(at("project")).toBeLessThan(at("claude"))
  expect(rows.some((r) => r.startsWith("  /clear") && r.endsWith("Clear the conversation (shadowed)"))).toBe(true)
  expect(rows.some((r) => r.includes("Say hello (hello.luau)"))).toBe(true)
})

test("plugin panels show in a box above the input", async () => {
  w = await world()
  fill(w, 1)
  type(w.app, "/panel")
  press(w.app, "enter")
  await waitFor(() => w.app.panels.size > 0, "the panel")
  const rows = shown(w, 60, 24)
  const at = rows.findIndex((r) => r.startsWith("  ╭─ CI "))
  expect(at).toBeGreaterThan(0)
  expect(rows[at]).toEndWith("─╮")
  expect(rows[at + 1]).toStartWith("  │ build passing")
  expect(rows[at + 2]).toStartWith("  │ 3 tests")
  expect(rows[at + 3]).toStartWith("  ╰───")
  expect(inputBox(rows)[0]).not.toBe(rows[at])
})

test("on a terminal: the window fills it, the wheel scrolls, and it redraws on resize", async () => {
  w = await world({ ...demo })
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame().split("\n")
    expect(frame[0]!.trim()).toBe("h7")
    expect(frame[21]).toStartWith("  │ › Ask anything")
    expect(frame.join("\n")).toContain("answer 19")

    await setup.mockMouse.scroll(20, 10, "up")
    await setup.renderOnce()
    frame = setup.captureCharFrame().split("\n")
    expect(w.app.scroll.following).toBe(false)
    expect(frame.join("\n")).not.toContain("answer 19")
    await setup.mockMouse.scroll(20, 10, "down")
    while (w.app.scroll.step());
    await setup.renderOnce()
    expect(w.app.scroll.following).toBe(true)

    setup.resize(60, 14)
    await setup.renderOnce()
    await setup.renderOnce()
    frame = setup.captureCharFrame().split("\n")
    expect(frame[0]!.trim()).toBe("h7")
    expect(frame[11]).toStartWith("  │ › Ask anything")
    expect(frame.slice(0, 10).join("\n")).toContain("answer 19")
    // Every cell is painted: no terminal colours show through.
    for (const line of setup.captureSpans().lines) {
      for (const s of line.spans) expect([palette("dark").bg, palette("dark").panel, palette("dark").selection]).toContain(hex(s.bg))
    }
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: a click on a tool unfolds it", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 3" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n", is_error: false })
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 60, height: 14, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame()
    const row = frame.split("\n").findIndex((r) => r.includes("✓ Ran seq 3"))
    expect(row).toBeGreaterThan(0)
    await setup.mockMouse.click(10, row)
    await setup.renderOnce()
    frame = setup.captureCharFrame()
    expect(frame).toContain("│ 1")
    expect(frame).toContain("│ 3")
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: a popup is drawn over the chat without moving it", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    const before = setup.captureCharFrame().split("\n")
    type(w.app, "/res")
    w.app.changed()
    await setup.renderOnce()
    const after = setup.captureCharFrame().split("\n")
    expect(after.join("\n")).toContain("│ › /resume")
    // The chat's top rows and the input box's place are unchanged.
    expect(after.slice(0, 6)).toEqual(before.slice(0, 6))
    expect(after.findIndex((r) => r.includes("│ › /res "))).toBe(before.findIndex((r) => r.includes("│ › Ask anything")))
  } finally {
    setup.renderer.destroy()
  }
})

// The owner's first message: "hey" showed only `• Hey! What` until the next
// message was sent. On the terminal, every delta must be drawn as it comes,
// and the whole answer once the turn ends, with no later event needed.
test("on a terminal: a streaming answer is drawn delta by delta, and whole when the turn ends", async () => {
  const hey = {
    match: "^hey$",
    steps: [
      { event: { kind: "thinking_delta" as const, text: "" } },
      { delay: 150 },
      { event: { kind: "text_delta" as const, text: "Hey! What" } },
      { delay: 150 },
      { event: { kind: "text_delta" as const, text: " are you working on" } },
      { delay: 150 },
      { event: { kind: "text_delta" as const, text: " today?" } },
      { event: { kind: "text" as const, text: "Hey! What are you working on today?" } },
    ],
  }
  w = await world({ ...demo, turns: [hey, ...demo.turns] })
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24 })
  const frame = async () => {
    await setup.renderOnce()
    return setup.captureCharFrame()
  }
  try {
    type(w.app, "hey")
    press(w.app, "enter")
    expect(await frame()).toContain("Thinking…")
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes("Hey! What"), "the first delta")
    expect(await frame()).toContain("    Hey! What")
    expect(await frame()).toMatch(/Writing…|Thinking…/)
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes('working on"'), "the second delta")
    expect(await frame()).toContain("    Hey! What are you working on")
    await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
    const done = await frame()
    expect(done).toContain("    Hey! What are you working on today?")
    expect(done).not.toContain("esc to interrupt")
  } finally {
    setup.renderer.destroy()
  }
})

// The owner: "selecting text makes it disappear for a minute". The chat was
// drawn in the terminal's default colours and no selection colour was set,
// so OpenTUI's selection swapped them: the default foreground went to the
// background slot (the terminal's background) and the transparent
// background became black text, black on dark until the next click.
test("on a terminal: selected text keeps its colour on the theme's selection background", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "user", text: "hello there" })
  w.app.transcript.apply({ kind: "text", text: "the quick brown fox jumps over" })
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 60, height: 14, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    const row = setup.captureCharFrame().split("\n").findIndex((r) => r.includes("quick"))
    const cells = () => {
      const out: { c: string; fg: string; bg: string }[] = []
      for (const s of setup.captureSpans().lines[row]!.spans) {
        for (const c of s.text) out.push({ c, fg: hex(s.fg), bg: hex(s.bg) })
      }
      return out
    }
    const selected = () => cells().filter((cell) => cell.bg === palette("dark").selection)
    const text = () => selected().map((cell) => cell.c).join("")
    expect(selected()).toEqual([])
    for (const cell of cells()) expect(cell.bg).toBe(palette("dark").bg)

    // While dragging.
    const at = setup.captureCharFrame().split("\n")[row]!.indexOf("quick")
    await setup.mockMouse.pressDown(at, row)
    await setup.mockMouse.emitMouseEvent("drag", at + 10, row)
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(palette("dark").fg)

    // Released: copied, and still shown through redraws and the toast.
    await setup.mockMouse.release(at + 10, row)
    await setup.renderOnce()
    expect(w.app.toast?.text).toBe("Shift+drag to copy with the terminal")
    w.app.changed()
    await setup.renderOnce()
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(palette("dark").fg)

    // New output does not move the chat under the selection.
    expect(w.app.scroll.following).toBe(false)
    for (let i = 0; i < 5; i++) w.app.transcript.apply({ kind: "text", text: `more ${i}` })
    w.app.changed()
    await setup.renderOnce()
    expect(text()).toBe("quick brown")

    // A resize lays the chat out again: the selection ends.
    setup.resize(50, 14)
    await setup.renderOnce()
    await setup.renderOnce()
    expect(setup.renderer.getSelection()?.getSelectedText() ?? "").toBe("")
    // And the chat follows new output again.
    expect(w.app.scroll.following).toBe(true)
  } finally {
    setup.renderer.destroy()
  }
})
