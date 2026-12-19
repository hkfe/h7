// The pager: approval input, a tool's whole output and its diff, with
// line numbers, search and copy, and H7's cuts marked apart from the CLI's.

import { afterEach, expect, test } from "bun:test"

import { char, ctrl, key } from "../src/input/key"
import type { ClientMessage } from "../src/protocol"
import { GUARD_MS } from "../src/state/app"
import { Pager, approvalPage, markOf, toolPage } from "../src/ui/pager"
import { frameText, screen } from "../src/ui/screen"
import { plain, width } from "../src/view/text"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { SEE_ALL, type Tool, outcome, seesAll, toolRows } from "../src/view/tools"
import { press, type, type World, world } from "./helpers"

let w: World | undefined
afterEach(() => w?.close())

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type)

const numbered = (n: number) => Array.from({ length: n }, (_, i) => `line ${i + 1}`).join("\n")
const bash = (output: string): Tool => ({ id: "t1", name: "Bash", input: { command: "seq 420" }, result: { output, isError: false }, ended: false })
const view = (p: Pager, columns = 60, rows = 12) => p.view(columns, rows).map((l) => plain(l).trimEnd())

function serverSays(w: World, event: import("../src/protocol").Event) {
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: Date.now(), event })
}

test("a 420-line output keeps line 420", () => {
  const p = toolPage(bash(numbered(420)), "")
  expect(p.text()).toContain("line 420")
  p.key(key("end"), 10)
  const rows = view(p)
  expect(rows.some((r) => /^\s*\d+\s+line 420$/.test(r))).toBe(true)
  // The footer says where it is.
  expect(rows[0]).toContain("of ")
})

test("an open tool says what H7 cut, and how to see it all", () => {
  const rows = toolRows(bash(numbered(420)), "", 80, true).map((l) => plain(l))
  expect(rows.some((r) => r.includes("line 200"))).toBe(true)
  expect(rows.some((r) => r.includes("line 201"))).toBe(false)
  const marker = rows.find((r) => r.includes("[h7 cut]"))
  expect(marker).toContain("220 more lines")
  expect(marker).toContain(SEE_ALL)
})

test("H7's cuts and the CLI's are marked apart", () => {
  expect(markOf("[1200 more bytes cut]")).toBe("h7")
  // Only the server's own note, as a row of its own: not text that merely holds it.
  expect(markOf("[h7 cut] made up by a tool")).toBeUndefined()
  expect(markOf("echo [1200 more bytes cut]")).toBeUndefined()
  expect(markOf("(Results are truncated. Consider using a more specific path or pattern.)")).toBe("upstream")
  expect(markOf("... [123 lines truncated] ...")).toBe("upstream")
  expect(markOf("an ordinary line about truncation")).toBeUndefined()
  const p = toolPage(bash("a\n(Results are truncated. Consider using a more specific path or pattern.)\nb\n[300 more bytes cut]"), "")
  const rows = view(p, 100, 14)
  expect(rows.some((r) => r.includes("[cut upstream]") && r.includes("Results are truncated"))).toBe(true)
  expect(rows.some((r) => r.includes("[h7 cut]") && r.includes("300 more bytes cut"))).toBe(true)
})

test("search jumps to a hit, n to the next; c copies everything", () => {
  const p = toolPage(bash(numbered(300).replace("line 150", "needle one").replace("line 250", "needle two")), "")
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) p.key(k, 10)
  expect(view(p).some((r) => r.includes("needle one"))).toBe(true)
  expect(view(p).some((r) => r.includes("needle two"))).toBe(false)
  p.key(char("n"), 10)
  expect(view(p).some((r) => r.includes("needle two"))).toBe(true)
  expect(view(p).at(-1)).toContain("2/2")
  expect(p.key(char("c"), 10)).toBe("copy")
  expect(p.key(char("q"), 10)).toBe("close")
})

test("an Edit's page has its whole diff, long lines wrapped, not cut", () => {
  const long = `${"x".repeat(90)}TAIL`
  const p = toolPage({ id: "e", name: "Edit", input: { file_path: "a.py", old_string: "old", new_string: long }, result: { output: "ok", isError: false }, ended: false }, "")
  const text = view(p, 50, 20).join("")
  expect(text).toContain("TAIL")
  expect(text).toContain("old")
})

test("an approval's page has its whole input, and says when H7 cut it", () => {
  const command = numbered(80)
  const card = { kind: "approval" as const, requestId: "r", tool: "Bash", input: { command }, cut: true }
  const p = approvalPage(card, "")
  expect(p.text()).toContain("line 80")
  expect(view(p, 100, 10).some((r) => r.includes("[h7 cut]"))).toBe(true)
})

test("ctrl+o on an approval opens its input in the pager, which draws the whole window", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: numbered(60) } })
  w.advance(GUARD_MS)
  const card = frameText(screen(w.app, 80, 24)).join("\n")
  expect(card).toContain("ctrl+o see all")
  press(w.app, ctrl("o"))
  expect(w.app.pager).toBeDefined()
  press(w.app, key("end"))
  const rows = frameText(screen(w.app, 80, 24))
  expect(rows).toHaveLength(24)
  expect(rows.some((r) => r.endsWith("line 60"))).toBe(true)
  // Keys go to the pager, not the card.
  press(w.app, char("y"))
  expect(w.app.cards).toHaveLength(1)
  press(w.app, char("q"))
  expect(w.app.pager).toBeUndefined()
  expect(w.app.cards).toHaveLength(1)
})

test("a cut approval is not allowed by a key alone: it needs allow typed", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo hi\n[9000 more bytes cut]" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, char("1"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
  expect(w.app.cards).toHaveLength(1)
  expect(frameText(screen(w.app, 80, 24)).join("\n")).toContain("Type allow")
  type(w.app, "alow")
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
  for (let i = 0; i < 4; i++) press(w.app, key("backspace"))
  type(w.app, "allow")
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve").map((m) => (m as { decision: string }).decision)).toEqual(["allow"])
})

test("a cut approval can still be denied with one key, and esc leaves the typed confirmation", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo hi" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, char("y"))
  press(w.app, key("escape"))
  expect(w.app.cards).toHaveLength(1)
  expect(frameText(screen(w.app, 80, 24)).join("\n")).not.toContain("Type allow")
  press(w.app, char("n"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve").map((m) => (m as { decision: string }).decision)).toEqual(["deny"])
})

test("a click on the cut row opens the tool in the pager, however narrow; a click elsewhere folds", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 420" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(420), is_error: false })
  const index = w.app.transcript.items.findIndex((i) => i.kind === "tool")
  w.app.click(index)
  expect(w.app.pager).toBeUndefined()
  expect(w.app.isExpanded(index)).toBe(true)
  // At 30 columns the cut row wraps: a click on any of its rows opens the pager, as the window routes it.
  press(w.app, ctrl("end"))
  const s = screen(w.app, 30, 60)
  const cut = s.chat.flatMap((row, i) => (seesAll(row) ? [i] : []))
  expect(cut.length).toBeGreaterThan(1)
  expect(cut.map((i) => plain(s.chat[i]!)).join(" ")).toContain("220 more")
  for (const row of cut) {
    w.app.click(s.owners[row]!, seesAll(s.chat[row]!))
    expect(w.app.pager?.text()).toContain("line 420")
    press(w.app, ctrl("c"))
    expect(w.app.pager).toBeUndefined()
  }
  expect(w.app.isExpanded(index)).toBe(true)
})

test("the pager's frame: title and place, numbered rows, marks, keys", () => {
  const out = `${numbered(12)}\n(Results are truncated. Consider using a more specific path.)\n[4000 more bytes cut]`
  const p = toolPage({ id: "t", name: "Bash", input: { command: "seq 12" }, result: { output: out, isError: false }, ended: false }, "")
  p.key(key("end"))
  expect(view(p, 64, 10)).toEqual([
    "Run seq 12                                     lines 12-18 of 18",
    " 12  line 8",
    " 13  line 9",
    " 14  line 10",
    " 15  line 11",
    " 16  line 12",
    " 17  [cut upstream] (Results are truncated. Consider using a",
    "     more specific path.)",
    " 18  [h7 cut] [4000 more bytes cut]",
    "↑↓ pgup pgdn home end · / search · c copy · q close",
  ])
})

test("an approval's page shows every key of the input, the server's h7_cut and an ACP input too", () => {
  const page = (tool: string, input: unknown) => approvalPage({ kind: "approval", requestId: "r", tool, input }, "").text()
  // The server's fallback when the input is too large: only the note.
  const cut = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { h7_cut: "this input is too large to show (900000 bytes)" }, cut: true }, "")
  expect(cut.text()).toContain('"h7_cut": "this input is too large to show (900000 bytes)"')
  expect(view(cut, 100, 12).some((r) => r.includes("[h7 cut]") && r.includes("h7_cut"))).toBe(true)
  expect(page("Bash", { input: "ls" })).toContain('"input": "ls"')
  const codex = page("Bash", { command: "rm -rf build", cwd: "/elsewhere", reason: "clean the build" })
  expect(codex).toContain("rm -rf build")
  expect(codex).toContain('"cwd": "/elsewhere"')
  expect(codex).toContain('"reason": "clean the build"')
  const notebook = page("NotebookEdit", { notebook_path: "n.ipynb", new_source: "x = 1", cell_id: "c7", edit_mode: "insert" })
  expect(notebook).toContain('"cell_id": "c7"')
  expect(notebook).toContain('"edit_mode": "insert"')
  // What a branch drew is not drawn twice.
  expect(page("Bash", { command: "ls" })).toBe("ls")
})

test("a row taller than the screen can be scrolled to its end, and search shows a hit in its tail", () => {
  const p = new Pager("long", [{ text: `${"word ".repeat(400)}TAIL` }])
  p.key(key("end"), 8)
  let rows = view(p, 40, 10)
  expect(rows.join("\n")).toContain("TAIL")
  expect(rows[0]).toContain("lines 1-1 of 1")
  p.key(key("home"), 8)
  expect(view(p, 40, 10).join("\n")).not.toContain("TAIL")
  p.key(key("down"), 8)
  expect(p.top).toBe(1)
  p.key(key("home"), 8)
  for (const k of [char("/"), ...[..."tail"].map((c) => char(c)), key("enter")]) p.key(k, 8)
  rows = view(p, 40, 10)
  expect(rows.join("\n")).toContain("TAIL")
  expect(rows.at(-1)).toContain("1/1")
})

test("an edit's page starts where its old text is before it runs, and where the card says after", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-pager-"))
  const file = join(dir, "a.py")
  writeFileSync(file, "one\ntwo\nthree\nfour\nold line\nsix\n")
  const input = { file_path: file, old_string: "old line", new_string: "new line" }
  expect(approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input }, dir).text()).toContain("@@ line 5")
  const done: Tool = { id: "e", name: "Edit", input, result: { output: "ok", isError: false }, ended: false, starts: [5] }
  writeFileSync(file, "new line\n")
  expect(toolPage(done, dir).text()).toContain("@@ line 5")
})

test("an edit's page says when only the line endings or the final newline change", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "a\r\nb\r\n", new_string: "a\nb" } }, "")
  expect(p.text()).toContain("line endings change from CRLF to LF")
  expect(p.text()).toContain("the final newline is removed")
  const newline = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "abc\r\n", new_string: "abc" } }, "")
  expect(newline.text()).toContain("the final newline is removed")
  expect(newline.text()).not.toContain("line endings")
  const crlf = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "a\r\n", new_string: "a\n" } }, "")
  expect(crlf.text()).toContain("line endings change from CRLF to LF")
  const plain = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "a", new_string: "b" } }, "")
  expect(plain.text()).not.toContain("line endings")
  expect(plain.text()).not.toContain("newline")
})

test("alt+o opens the newest tool, a short diff too; left and right step through the tools", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(3), is_error: false })
  const edit = { file_path: "a.py", old_string: `${"x".repeat(200)}`, new_string: "y" }
  serverSays(w, { kind: "tool_call", id: "t2", name: "Edit", input: edit })
  serverSays(w, { kind: "tool_result", id: "t2", output: "ok", is_error: false })
  press(w.app, char("o", { alt: true }))
  expect(w.app.pager?.text()).toContain("x".repeat(200))
  expect(frameText(screen(w.app, 80, 24)).at(-1)).toContain("←→ tools")
  press(w.app, key("left"))
  expect(w.app.pager?.text()).toContain("line 3")
  press(w.app, key("left"))
  expect(w.app.pager?.text()).toContain("line 3")
  press(w.app, key("right"))
  expect(w.app.pager?.text()).toContain("x".repeat(200))
  press(w.app, char("q"))
  expect(w.app.pager).toBeUndefined()
})

test("a paste and the wheel go to the open pager, not under it", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 300" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(300), is_error: false })
  press(w.app, char("o", { alt: true }))
  screen(w.app, 80, 24)
  w.app.wheel("down")
  expect(w.app.pager?.top).toBe(3)
  w.app.paste("ignored")
  press(w.app, char("/"))
  w.app.paste("line 2\n50")
  expect(w.app.pager?.typing).toBe("line 2 50")
  press(w.app, key("escape"))
  press(w.app, char("q"))
  expect(w.app.pager).toBeUndefined()
  expect(w.app.composer.text()).toBe("")
})

test("an approval's page says when its card is gone", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  press(w.app, ctrl("o"))
  expect(w.app.pager?.tag).toBe("approval")
  serverSays(w, { kind: "approval_resolved", request_id: "p1" })
  expect(w.app.pager?.tag).toBe("no longer waiting")
  expect(frameText(screen(w.app, 80, 24))[0]).toContain("Run ls · no longer waiting")
})

test("a long title is cut, never its tag", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "x".repeat(200) } }, "")
  const head = view(p, 60, 10)[0]!
  expect(head).toContain("…")
  expect(head).toContain("· approval")
})

test("a copy's toast shows under the open pager", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(3), is_error: false })
  press(w.app, char("o", { alt: true }))
  press(w.app, char("c"))
  const rows = frameText(screen(w.app, 80, 24))
  expect(rows).toHaveLength(24)
  expect(rows.at(-1)).toMatch(/Copied 7 lines|Could not copy/)
  expect(rows.at(-2)).toContain("q close")
})

test("a large Read draws only what shows, and says how much more there is", () => {
  const output = Array.from({ length: 300_000 }, (_, i) => `${i + 1}\tline`).join("\n")
  const read: Tool = { id: "r", name: "Read", input: { file_path: "big.txt" }, result: { output, isError: false }, ended: false }
  const open = outcome(read, "", 80).open.map(plain)
  expect(open).toHaveLength(201)
  expect(open.at(-1)).toContain("299800 more lines")
})

test("a Grep the CLI cut says so, though H7 cut nothing", () => {
  const grep: Tool = {
    id: "g",
    name: "Grep",
    input: { pattern: "x" },
    result: { output: "Found 3 files\na.ts\nb.ts\nc.ts\n(Results are truncated. Consider using a more specific path or pattern.)", isError: false },
    ended: false,
  }
  const open = outcome(grep, "", 80).open.map(plain)
  expect(open).toHaveLength(4)
  expect(open.at(-1)).toContain("[cut upstream] (Results are truncated")
})

// The TUI frame of the pager over a whole window, cell for cell as text.
test("the pager's window: title, numbered rows and keys", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 4", description: "Count to four" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(4), is_error: false })
  press(w.app, char("o", { alt: true }))
  expect(frameText(screen(w.app, 72, 14))).toEqual([
    "Run seq 4                                               lines 1-10 of 10",
    "  1  input",
    "  2  seq 4",
    "  3",
    "  4  Count to four",
    "  5",
    "  6  output",
    "  7  line 1",
    "  8  line 2",
    "  9  line 3",
    " 10  line 4",
    "",
    "",
    "↑↓ pgup pgdn home end · / search · ←→ tools · c copy · q close",
  ])
})

// Round 2.

test("enter in the typed allow waits out the guard when the card comes back from the pager", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "make\n[9000 more bytes cut]" }, cut: true, always: "make", always_scopes: ["global"] })
  w.advance(GUARD_MS)
  press(w.app, char("1"))
  type(w.app, "allow")
  press(w.app, ctrl("o"))
  press(w.app, char("q"))
  // Back from the pager: the card is in sight again, under a fresh guard.
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
  w.advance(GUARD_MS)
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toHaveLength(1)
})

test("closing an approval's page after the card went elsewhere does not send the draft at once", async () => {
  w = await world()
  type(w.app, "half a thought")
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  press(w.app, ctrl("o"))
  serverSays(w, { kind: "approval_resolved", request_id: "p1" })
  press(w.app, char("q"))
  const before = sent(w, "session.send").length
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.send")).toHaveLength(before)
  expect(w.app.composer.text()).toBe("half a thought")
})

test("an input key of another kind than drawn shows as JSON; each edit keeps its own keys", () => {
  const page = (tool: string, input: unknown) => approvalPage({ kind: "approval", requestId: "r", tool, input }, "").text()
  const acp = page("Bash", { command: ["rm", "-rf", "build"] })
  expect(acp).toContain('"command": [')
  expect(acp).toContain('"-rf"')
  const multi = page("MultiEdit", { file_path: "a.py", edits: [{ old_string: "a", new_string: "b", replace_all: true }, { old_string: "c", new_string: "d", why: "x" }, "odd"] })
  expect(multi).toContain("(replace all)")
  expect(multi).toContain('"why": "x"')
  expect(multi).toContain('"odd"')
  expect(page("Write", { file_path: "a", content: 7 })).toContain('"content": 7')
})

test("line endings a diff or a file does not show are said", () => {
  const edit = (old_string: string, new_string: string) => approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string, new_string } }, "").text()
  expect(edit("a\r\nb\r\n", "a\r\nb\n")).toContain("line endings change from CRLF to mixed CRLF and LF")
  expect(edit("a\r\nb\n", "a\nb\r\n")).toContain("which lines end in CRLF changes")
  expect(edit("a\n", "b\r\n")).toContain("line endings change from LF to CRLF")
  const write = (content: string) => approvalPage({ kind: "approval", requestId: "r", tool: "Write", input: { file_path: "a.txt", content } }, "").text()
  expect(new Set([write("abc"), write("abc\n"), write("abc\r\n")]).size).toBe(3)
  expect(write("abc")).toContain("no newline at the end")
  expect(write("abc\r\n")).toContain("line endings: CRLF")
  expect(write("abc\n")).not.toContain("line endings")
})

test("a running tool's page says what it does not keep, and is made again when the result comes", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 420" } })
  serverSays(w, { kind: "tool_output", id: "t1", text: numbered(30) })
  press(w.app, char("o", { alt: true }))
  expect(w.app.pager?.text()).toContain("10 earlier lines are not kept while it runs")
  expect(w.app.pager?.rows.find((r) => r.text.includes("earlier lines"))?.mark).toBe("h7")
  press(w.app, key("end"))
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(420), is_error: false })
  expect(w.app.pager?.text()).toContain("line 420")
  expect(w.app.pager?.text()).not.toContain("earlier lines")
  // Still at the end, where it was.
  expect(frameText(screen(w.app, 80, 24)).some((r) => r.endsWith("line 420"))).toBe(true)
})

test("an agent's page has all of its output, tags and an unclosed usage block too", () => {
  const output = "<result>\nthe answer\n</result>\n<usage>tokens: 5\nafter the usage\n[300 more bytes cut]"
  const text = toolPage({ id: "a", name: "Task", input: { description: "look" }, result: { output, isError: false }, ended: false }, "").text()
  for (const part of ["<result>", "the answer", "<usage>tokens: 5", "after the usage", "[300 more bytes cut]"]) expect(text).toContain(part)
})

test("an edit that never finished does not read the file as it is now", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-pager-"))
  const file = join(dir, "a.py")
  writeFileSync(file, "one\ntwo\nthree\nfour\nold line\n")
  const input = { file_path: file, old_string: "old line", new_string: "new line" }
  const text = toolPage({ id: "e", name: "Edit", input, ended: true }, dir).text()
  expect(text).toContain("@@ line not known")
  expect(text).not.toContain("@@ line 5")
})

test("input text cannot pose as H7's cut; the server's own note can, when it cut the input", () => {
  const command = "[h7 cut] nothing was cut\n[300 more bytes cut]"
  const whole = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command } }, "")
  expect(whole.rows.filter((r) => r.mark)).toEqual([])
  const cut = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command }, cut: true }, "")
  expect(cut.rows.filter((r) => r.mark).map((r) => r.text)).toEqual([expect.stringContaining("The agent gets the whole input"), "[300 more bytes cut]"])
  expect(cut.text()).not.toContain("Claude")
  // In a diff too, after its sign.
  const edit = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a", old_string: "a", new_string: "b\n[300 more bytes cut]" }, cut: true }, "")
  expect(edit.rows.filter((r) => r.mark === "h7").map((r) => r.text)).toContain("+ [300 more bytes cut]")
})

test("an approval that comes while the pager is open says so under it", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(3), is_error: false })
  press(w.app, char("o", { alt: true }))
  expect(frameText(screen(w.app, 80, 24)).at(-1)).toContain("q close")
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "ls" } })
  const rows = frameText(screen(w.app, 80, 24))
  expect(rows).toHaveLength(24)
  expect(rows.at(-1)).toContain("1 waiting for you")
  // Its own page does not count the card it shows.
  press(w.app, char("q"))
  w.advance(GUARD_MS)
  press(w.app, ctrl("o"))
  expect(frameText(screen(w.app, 80, 24)).at(-1)).not.toContain("waiting for you")
})

test("search goes to each hit, two in one long row too", () => {
  const p = new Pager("long", [{ text: `needle AAA ${"word ".repeat(300)}needle ZZZ` }, { text: "needle three" }])
  view(p, 40, 10)
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) p.key(k, 8)
  expect(p.hits()).toHaveLength(3)
  let rows = view(p, 40, 10)
  expect(rows.at(-1)).toContain("1/3")
  expect(rows.join("\n")).toContain("AAA")
  p.key(char("n"), 8)
  rows = view(p, 40, 10)
  expect(rows.at(-1)).toContain("2/3")
  expect(rows.join("\n")).toContain("ZZZ")
  expect(rows.join("\n")).not.toContain("AAA")
})

test("a wide title and a long search stay inside the window", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "界".repeat(100) } }, "")
  const head = p.view(60, 10)[0]!
  expect(width(plain(head))).toBe(60)
  expect(plain(head)).toContain("· approval")
  expect(plain(head)).toContain("lines 1-1 of 1")
  p.key(char("/"))
  for (const c of "x".repeat(200)) p.key(char(c))
  const rows = p.view(60, 10)
  expect(width(plain(rows.at(-1)!))).toBeLessThanOrEqual(60)
  expect(p.cursor(10)![0]).toBeLessThanOrEqual(59)
})
