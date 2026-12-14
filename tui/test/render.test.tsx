import { afterEach, expect, test } from "bun:test"
import type { RGBA } from "@opentui/core"
import { testRender } from "@opentui/solid"

import { ctrl, key } from "../src/input/key"
import { duration } from "../src/state/picker"
import { Reveal } from "../src/ui/reveal"
import { PLACEHOLDER } from "../src/ui/composer"
import { frame, frameText, screen } from "../src/ui/screen"
import { Scroll } from "../src/ui/scroll"
import { spinnerFrame, verb, workingLine } from "../src/ui/spinner"
import { selectionColors } from "../src/ui/theme"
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

/** The rows of the last box: from its top border to its bottom border. */
const inputBox = (rows: string[]) => {
  const top = rows.findLastIndex((r) => r.startsWith("╭"))
  return rows.slice(top, rows.findIndex((r, i) => i > top && r.startsWith("╰")) + 1)
}

/** Every background a span of the frame paints: only diff lines may. */
function backgrounds(s: ReturnType<typeof screen>): string[] {
  const found = new Set<string>()
  for (const line of frame(s)) for (const span of line) if (span.style?.bg) found.add(span.style.bg)
  return [...found].sort()
}

test("the window: the welcome box on top, the chat under it, the input pinned at the bottom with a hint line", async () => {
  w = await world()
  await pong(w)
  const rows = shown(w, 100, 24)
  expect(rows.length).toBe(24)
  for (const row of rows) expect(width(row)).toBeLessThanOrEqual(100)
  // No top bar: the welcome box is the first thing, at the left.
  expect(rows[0]).toMatch(/^╭─+╮$/)
  expect(rows[1]).toMatch(/^│ \* Welcome to H7! +│$/)
  expect(rows[3]).toContain("/help for help, ctrl+r for chats")
  expect(rows[5]).toContain("cwd: /work/demo")
  // The chat flows from the top, one blank row between items.
  expect(rows.slice(7, 11)).toEqual(["", "> Reply with exactly: pong", "", "● pong"])
  // The input spans the window, a hint line under it.
  const box = inputBox(rows)
  expect(box).toEqual([`╭${"─".repeat(98)}╮`, `│ > ${PLACEHOLDER}`.padEnd(99) + "│", `╰${"─".repeat(98)}╯`])
  expect(rows.indexOf(box[2]!)).toBe(22)
  expect(rows[23]).toBe("  ? for shortcuts")
  expect(rows.join("\n")).not.toContain("claude-fable")
})

test("plugin segments go on the right of the hint line, in order of their keys", async () => {
  w = await world()
  w.app.segments.set("model.luau", { text: "opus 5.5" })
  w.app.segments.set("context.luau", { text: "12% context" })
  w.app.segments.set("cost.luau", { text: "$0.04" })
  const hint = shown(w, 80, 20)[19]!
  expect(hint).toStartWith("  ? for shortcuts ")
  expect(hint).toEndWith("12% context · $0.04 · opus 5.5")
  expect(width(hint)).toBe(78)
  // Too narrow for all: the first ones go.
  const narrow = shown(w, 40, 20)[19]!
  expect(narrow).toEndWith("$0.04 · opus 5.5")
  expect(narrow).not.toContain("context")
  // The segments are dim unless the plugin styled them.
  const line = frame(screen(w.app, 80, 20))[19]!
  expect(line.find((s) => s.text === "opus 5.5")?.style).toEqual({ fg: "dim" })
})

test("a permission mode other than the default shows on the hint line, as in Claude Code", async () => {
  w = await world()
  w.app.session!.mode = "acceptEdits"
  expect(shown(w, 80, 20)[19]).toBe("  accept edits on")
})

test("the content uses the whole window, from its left edge", async () => {
  w = await world()
  fill(w, 1)
  const s = screen(w.app, 160, 30)
  expect(s.width).toBe(160)
  expect(s.left).toBe(0)
  expect(inputBox(frameText(s))[0]).toBe(`╭${"─".repeat(158)}╮`)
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
    const box = inputBox(text)
    expect(box.length).toBe(3)
    expect(box[1]).toStartWith("│ > Try")
    expect(text[rows - 1]).toStartWith("  ? for shortcuts")
    for (const row of text) expect(width(row)).toBeLessThanOrEqual(columns)
    expect(s.cursor).toEqual([4, rows - 3])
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

test("the moment a message is sent, the spinner line shows over the input", async () => {
  w = await world()
  type(w.app, "Read the file")
  press(w.app, "enter")
  // Before the server answers.
  expect(w.app.workingFor()).toBeDefined()
  let rows = shown(w, 120, 24)
  const at = rows.findIndex((r) => r.includes("esc to interrupt"))
  expect(rows[at]).toMatch(/^[·+×*] [A-Z][a-z]+… \(\d+s · esc to interrupt\)$/)
  // Just over the input, a blank row apart.
  expect(rows[at + 1]).toBe("")
  expect(rows[at + 2]).toStartWith("╭")
  const word = w.app.verb()
  const line = frame(screen(w.app, 120, 24))[at]!
  expect(line[0]!.style?.fg).toBe("accent")
  expect(line[1]!.style?.fg).toBe("accent")
  expect(line[2]!.style?.fg).toBe("dim")
  await waitFor(() => w.app.transcript.items.some((i) => i.kind === "tool"), "the tool")
  // The verb stays for the whole turn.
  expect(w.app.verb()).toBe(word)
  await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
  rows = shown(w, 120, 24)
  expect(rows.join("\n")).not.toContain("esc to interrupt")
  expect(plain(workingLine("Pondering", 12_400))).toBe(`${spinnerFrame(12_400)} Pondering… (12s · esc to interrupt)`)
  expect(duration(185_000)).toBe("3m 05s")
  expect(duration(3_723_000)).toBe("1h 02m 03s")
})

test("the spinner twinkles in glyphs Cascadia Mono has", () => {
  expect(spinnerFrame(0)).toBe("·")
  expect(spinnerFrame(120)).toBe("+")
  expect(spinnerFrame(360)).toBe("*")
  expect(spinnerFrame(720)).toBe("·")
  expect(verb(1000)).toBe(verb(1000))
})

test("an empty chat shows the welcome box and this folder's recent chats", async () => {
  w = await world()
  await waitFor(() => w.app.recent.length > 0, "the recent chats")
  let rows = shown(w, 80, 24)
  expect(rows[1]).toContain("* Welcome to H7!")
  const at = rows.indexOf(" Recent chats")
  expect(at).toBe(8)
  expect(rows[at + 1]).toMatch(/^ {3}Earlier question · (\d+[mhdw] ago|now|yesterday)$/)
  // Only this folder's chats.
  expect(rows.join("\n")).not.toContain("Plan the release")
  const box = inputBox(rows)
  expect(box[1]).toStartWith("│ > Try")
  const s = screen(w.app, 80, 24)
  expect(s.cursor![1]).toBe(rows.indexOf(box[1]!))

  // Up picks a recent chat; typing goes to the input; Enter opens a picked one.
  press(w.app, "up")
  expect(w.app.recentSelected).toBe(0)
  rows = shown(w, 80, 24)
  expect(rows[at + 1]).toMatch(/^ ❯ Earlier question/)
  expect(rows[23]).toBe("  enter to open · esc to cancel")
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

test("? shows the shortcuts in the hint line's place", async () => {
  w = await world()
  type(w.app, "?")
  const rows = shown(w, 100, 24)
  expect(rows[21]).toContain("/ for commands")
  expect(rows[21]).toContain("ctrl+o to expand tools")
  expect(rows[23]).toContain("esc to interrupt")
  expect(rows[20]).toStartWith("╰")
})

test("the input grows to eight rows, then scrolls", async () => {
  w = await world()
  fill(w, 1)
  w.app.paste("one\ntwo\nthree")
  let rows = shown(w, 40, 24)
  let box = inputBox(rows)
  expect(box.slice(1, 4)).toEqual(["│ > one                                │", "│   two                                │", "│   three                              │"])
  expect(screen(w.app, 40, 24).cursor).toEqual([9, rows.indexOf(box[3]!)])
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
  const last = (rows: string[]) => rows[rows.indexOf(inputBox(rows)[0]!) - 2]!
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
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 5" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n4\n5\n", is_error: false })
  expect(shown(w, 60, 20).join("\n")).toContain("● Bash(seq 5)\n  └ 1\n    2\n    3\n    … +2 lines (ctrl+o to expand)")
  press(w.app, ctrl("o"))
  expect(shown(w, 60, 20).join("\n")).toContain("    4\n    5")
  press(w.app, ctrl("o"))
  expect(shown(w, 60, 20).join("\n")).not.toContain("    5")
})

test("an approval takes the input's place, in Claude Code's words; the spinner waits", async () => {
  w = await world()
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w.app.cards.length > 0, "the approval")
  const s = screen(w.app, 80, 24)
  const rows = frameText(s)
  const box = inputBox(rows)
  expect(box[1]).toMatch(/^│ Create file +│$/)
  expect(box.join("\n")).toContain("│   probe.txt")
  expect(box.join("\n")).toContain("│ Do you want to create probe.txt?")
  expect(box.join("\n")).toContain("│ ❯ 1. Yes ")
  expect(box.join("\n")).toContain("│   2. Edit the input first ")
  expect(box.join("\n")).toContain("│   3. No, and tell H7 what to do differently (esc) ")
  expect(rows.indexOf(box[box.length - 1]!)).toBe(22)
  expect(rows[23]).toStartWith("  ↑↓ to select · enter to confirm")
  // The input is gone while it waits, and so is the spinner line.
  expect(rows.join("\n")).not.toContain(PLACEHOLDER)
  expect(rows.join("\n")).not.toContain("esc to interrupt")
  expect(s.cursor).toBeUndefined()
  // Its border is Claude Code's blue-violet; the chosen option is in the accent.
  const lines = frame(s)
  expect(lines[rows.indexOf(box[0]!)]![0]!.style?.fg).toBe("violet")
  const yes = lines[rows.findIndex((r) => r.includes("❯ 1. Yes"))]!
  expect(yes.find((sp) => sp.text === "1. Yes")?.style?.fg).toBe("accent")
})

test("an edit's approval shows the numbered diff", async () => {
  w = await world()
  w.app.cards.push({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "/work/demo/a.py", old_string: "x = 1", new_string: "x = 2" } })
  const s = screen(w.app, 80, 30)
  const rows = frameText(s)
  expect(rows.join("\n")).toContain("│ Edit file")
  expect(rows.join("\n")).toContain("│   a.py")
  expect(rows.some((r) => r.startsWith("│   1 - x = 1"))).toBe(true)
  expect(rows.some((r) => r.startsWith("│   1 + x = 2"))).toBe(true)
  expect(rows.join("\n")).toContain("Do you want to make this edit to a.py?")
  expect(backgrounds(s)).toEqual(["added", "removed"])
})

test("the menu lists under the input; the chat picker takes the input's place", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  type(w.app, "/res")
  let s = screen(w.app, 80, 24)
  let rows = frameText(s)
  const box = inputBox(rows)
  expect(box[1]).toStartWith("│ > /res")
  const under = rows.slice(rows.indexOf(box[2]!) + 1).filter(Boolean)
  expect(under[0]).toMatch(/^ {2}\/resume +Open another chat +h7/)
  // The highlighted command is in the accent, the others' descriptions dim.
  const line = frame(s)[rows.indexOf(under[0]!)]!
  expect(line.find((sp) => sp.text === "/resume")?.style).toEqual({ fg: "accent", bold: true })
  w.app.composer.clear()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  s = screen(w.app, 80, 24)
  rows = frameText(s)
  const all = rows.join("\n")
  expect(all).toContain("│ Resume a chat ")
  expect(all).toContain("│ > type to filter ")
  expect(all).toMatch(/❯ Earlier question\s+here\s+\S+\s+│/)
  expect(all).toMatch(/ {3}Plan the release\s+other\s+\S+\s+│/)
  expect(rows[23]).toStartWith("  ↑↓ to select · enter to open · esc to cancel")
  // The cursor sits in the filter.
  const row = rows[s.cursor![1]]!
  expect(row).toContain("type to filter")
  expect(s.cursor![0]).toBe(4)
})

test("menu rows say where each command comes from, on the right", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  fill(w, 1)
  type(w.app, "/")
  let rows = shown(w, 80, 30)
  const row = (name: string) => rows.find((r) => r.includes(` /${name} `)) ?? ""
  expect(row("clear")).toEndWith("h7 · runs")
  type(w.app, "d")
  rows = shown(w, 80, 30)
  expect(row("deploy")).toEndWith("project")
  w.app.composer.set("/h")
  rows = shown(w, 80, 30)
  expect(rows.some((r) => r.includes("/hello") && r.endsWith("script · hello.luau"))).toBe(true)
})

test("help lists the keys, then commands grouped by where they come from", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  w.app.help()
  const rows = shown(w, 120, 90)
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

test("plugin panels show in a dim box above the input", async () => {
  w = await world()
  fill(w, 1)
  type(w.app, "/panel")
  press(w.app, "enter")
  await waitFor(() => w.app.panels.size > 0, "the panel")
  const rows = shown(w, 60, 24)
  const at = rows.findIndex((r) => r.startsWith("╭─ CI "))
  expect(at).toBeGreaterThan(0)
  expect(rows[at]).toEndWith("─╮")
  expect(rows[at + 1]).toStartWith("│ build passing")
  expect(rows[at + 2]).toStartWith("│ 3 tests")
  expect(rows[at + 3]).toStartWith("╰───")
  expect(inputBox(rows)[0]).not.toBe(rows[at])
})

test("no background is painted but on diff lines: not the chat, the boxes, the menu or the picker", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  await waitFor(() => w.app.recent.length > 0, "the recent chats")
  w.app.segments.set("cost.luau", { text: "$0.04" })
  expect(backgrounds(screen(w.app, 100, 30))).toEqual([])
  press(w.app, "up")
  expect(backgrounds(screen(w.app, 100, 30))).toEqual([])
  press(w.app, "escape")
  w.app.transcript.apply({ kind: "user", text: "make it `fast`" })
  w.app.transcript.apply({ kind: "thinking_delta", text: "hmm" })
  w.app.transcript.apply({ kind: "text", text: "# Done\n- **bold** and `code`\n```ts\nconst x = 1\n```\n> quote" })
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "false" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "boom", is_error: true })
  w.app.transcript.apply({ kind: "notice", text: "careful", level: "warn" })
  expect(backgrounds(screen(w.app, 100, 40))).toEqual([])
  w.app.transcript.apply({ kind: "tool_call", id: "2", name: "Edit", input: { file_path: "/x/a.rs", old_string: "a", new_string: "b" } })
  w.app.transcript.apply({ kind: "tool_result", id: "2", output: "ok", is_error: false })
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["added", "removed"])
  type(w.app, "/")
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["added", "removed"])
  w.app.composer.clear()
  press(w.app, ctrl("r"))
  await waitFor(() => w.app.picker !== undefined, "the picker")
  expect(backgrounds(screen(w.app, 100, 40))).toEqual(["added", "removed"])
})

test("on a terminal: the window fills it on the terminal's own colours, the wheel scrolls, and it redraws on resize", async () => {
  w = await world({ ...demo })
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame().split("\n")
    expect(frame[21]).toStartWith("│ > Try")
    expect(frame[23]).toStartWith("  ? for shortcuts")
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
    expect(frame[11]).toStartWith("│ > Try")
    expect(frame.slice(0, 10).join("\n")).toContain("answer 19")
    // No cell has a painted background: the terminal's own shows everywhere.
    for (const line of setup.captureSpans().lines) {
      for (const s of line.spans) expect({ text: s.text, bg: s.bg.intent }).toEqual({ text: s.text, bg: "default" })
    }
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: a click on a tool unfolds it", async () => {
  w = await world()
  w.app.transcript.apply({ kind: "tool_call", id: "1", name: "Bash", input: { command: "seq 5" } })
  w.app.transcript.apply({ kind: "tool_result", id: "1", output: "1\n2\n3\n4\n5\n", is_error: false })
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 60, height: 20, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    let frame = setup.captureCharFrame()
    const row = frame.split("\n").findIndex((r) => r.includes("● Bash(seq 5)"))
    expect(row).toBeGreaterThan(0)
    expect(frame).not.toContain("    5")
    await setup.mockMouse.click(10, row)
    await setup.renderOnce()
    frame = setup.captureCharFrame()
    expect(frame).toContain("    4")
    expect(frame).toContain("    5")
  } finally {
    setup.renderer.destroy()
  }
})

test("on a terminal: the menu opens under the input without moving the chat's top", async () => {
  w = await world()
  await waitFor(() => w.app.commands.length > 0, "the commands")
  fill(w, 20)
  const setup = await testRender(() => <Window app={w.app} theme="dark" />, { width: 80, height: 24, useMouse: true })
  try {
    w.app.changed()
    await setup.renderOnce()
    type(w.app, "/res")
    w.app.changed()
    await setup.renderOnce()
    const after = setup.captureCharFrame().split("\n")
    expect(after.some((r) => /^ {2}\/resume +Open another chat/.test(r))).toBe(true)
    const box = after.findIndex((r) => r.startsWith("│ > /res"))
    expect(after[box + 2]).toMatch(/^ {2}\/resume/)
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
    expect(await frame()).toContain("esc to interrupt")
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes("Hey! What"), "the first delta")
    expect(await frame()).toContain("● Hey! What")
    expect(await frame()).toContain("esc to interrupt")
    await waitFor(() => JSON.stringify(w.app.transcript.items).includes('working on"'), "the second delta")
    expect(await frame()).toContain("● Hey! What are you working on")
    await waitFor(() => w.turns() === 1 && w.app.workingFor() === undefined, "the end of the turn")
    const done = await frame()
    expect(done).toContain("● Hey! What are you working on today?")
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
// Round 3 draws on the terminal's own colours again, so the selection
// has its own text and background colours, which read on any terminal.
test("on a terminal: selected text shows in the selection's own colours, and stays", async () => {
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
        for (const c of s.text) out.push({ c, fg: hex(s.fg), bg: s.bg.intent === "default" ? "default" : hex(s.bg) })
      }
      return out
    }
    const selection = selectionColors("dark")
    const selected = () => cells().filter((cell) => cell.bg === hex(selection.bg))
    const text = () => selected().map((cell) => cell.c).join("")
    expect(selected()).toEqual([])

    // While dragging.
    const at = setup.captureCharFrame().split("\n")[row]!.indexOf("quick")
    await setup.mockMouse.pressDown(at, row)
    await setup.mockMouse.emitMouseEvent("drag", at + 10, row)
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(hex(selection.fg))

    // Released: copied, and still shown through redraws and the toast.
    await setup.mockMouse.release(at + 10, row)
    await setup.renderOnce()
    expect(w.app.toast?.text).toBe("Shift+drag to copy with the terminal")
    w.app.changed()
    await setup.renderOnce()
    await setup.renderOnce()
    expect(text()).toBe("quick brown")
    for (const cell of selected()) expect(cell.fg).toBe(hex(selection.fg))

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
