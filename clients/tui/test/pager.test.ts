// The pager: approval input, a tool's whole output and its diff, with
// line numbers, search and copy, and H7's cuts marked apart from the CLI's.

import { afterEach, expect, test } from "bun:test"

import { viewOf, withView } from "../mock/view"
import { char, ctrl, key } from "../src/input/key"
import type { ClientMessage, Event } from "../src/protocol"
import { GUARD_MS, keyReserved } from "../src/state/app"
import { approvalBox } from "../src/ui/cards"
import { Pager, approvalPage, markOf, serverCut, toolPage } from "../src/ui/pager"
import { frameText, screen } from "../src/ui/screen"
import { plain, width } from "../src/view/text"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { SEE_ALL, type Tool, outcome, seesAll, toolRows } from "../src/view/tools"
import { Transcript } from "../src/view/transcript"
import { press, type, type World, world } from "./helpers"

let w: World | undefined
afterEach(() => w?.close())

const sent = (w: World, type: ClientMessage["type"]) => w.server.received.filter((m) => m.type === type)

const numbered = (n: number) => Array.from({ length: n }, (_, i) => `line ${i + 1}`).join("\n")
const bash = (output: string): Tool => ({ id: "t1", name: "Bash", input: { command: "seq 420" }, result: { output, isError: false }, ended: false })
/** `start` as the server cuts it: padded to 256 bytes, the hardest cut it keeps, then its note. */
const serverCutOf = (start: string, left = 300) => `${start}${"z".repeat(256 - new TextEncoder().encode(start).length)}\n[${left} more bytes cut]`
const view = (p: Pager, columns = 60, rows = 12) => p.view(columns, rows).map((l) => plain(l).trimEnd())

function serverSays(w: World, event: import("../src/protocol").Event) {
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  // As h7-server sends it: a tool call or an approval with its view.
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: Date.now(), event: withView(event, w.app.transcript.cwd) })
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
  expect(markOf("[5 more lines truncated]")).toBe("upstream")
  // Source that quotes the notice is not one.
  expect(markOf('expect(out).toContain("... [123 lines truncated] ...")')).toBeUndefined()
  expect(markOf("// see [3 lines truncated] below")).toBeUndefined()
  expect(view(toolPage(bash('a\nexpect(x).toBe("[3 lines truncated]")\n'), ""), 100, 14).join("\n")).not.toContain("[cut upstream]")
  expect(markOf("an ordinary line about truncation")).toBeUndefined()
  const p = toolPage(bash(serverCutOf("a\n(Results are truncated. Consider using a more specific path or pattern.)\nb\n")), "")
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
  const out = serverCutOf(`${numbered(12)}\n(Results are truncated. Consider using a more specific path.)\n`, 4000)
  const p = toolPage({ id: "t", name: "Bash", input: { command: "seq 12" }, view: viewOf("Bash", { command: "seq 12" }), result: { output: out, isError: false }, ended: false }, "")
  p.key(key("end"))
  expect(view(p, 64, 10)).toEqual([
    "Run seq 12                                     lines 14-19 of 19",
    " 14  line 10",
    " 15  line 11",
    " 16  line 12",
    " 17  [cut upstream] (Results are truncated. Consider using a",
    "     more specific path.)",
    " 18  zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    "     zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    " 19  [h7 cut] [4000 more bytes cut]",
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

test("an approval page does not say line 1 when the file does not hold the old text", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-pager-"))
  const file = join(dir, "a.py")
  writeFileSync(file, "one\ntwo\n")
  const page = (file_path: string, cwd: string) => approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path, old_string: "gone", new_string: "new" } }, cwd).text()
  // A file without the old text, a file that is not there, and no path at all.
  for (const text of [page(file, dir), page(join(dir, "missing.py"), dir), page("", "")]) {
    expect(text).toContain("@@ line not known")
    expect(text).not.toContain("@@ line 1")
  }
})

test("an edit's page says when only the line endings or the final newline change", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "a\r\nb\r\n", new_string: "a\nb" } }, "")
  expect(p.text()).toContain("line endings change from CRLF to LF")
  expect(p.text()).toContain("the final newline is removed")
  const newline = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "abc\r\n", new_string: "abc" } }, "")
  expect(newline.text()).toContain("the final newline is removed")
  expect(newline.text()).not.toContain("line endings change")
  // The newline it removes is CRLF: not the same edit as one that removes LF.
  expect(newline.text()).toContain("the old text's line endings: CRLF")
  const crlf = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "a\r\n", new_string: "a\n" } }, "")
  expect(crlf.text()).toContain("line endings change from CRLF to LF")
  const plain = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: "a", new_string: "b" } }, "")
  expect(plain.text()).not.toContain("line endings")
  expect(plain.text()).not.toContain("newline")
  // Endings both texts share still show: these three edits draw three pages.
  const edit = (old_string: string, new_string: string) => approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string, new_string } }, "").text()
  expect(new Set([edit("a", "b"), edit("a\n", "b\n"), edit("a\r\n", "b\r\n")]).size).toBe(3)
  expect(edit("a\r\n", "b\r\n")).toContain("line endings: CRLF, unchanged")
  expect(edit("a\n", "b\n")).toContain("both end in a final newline")
})

test("ctrl+o opens the newest tool, a short diff too; left and right step through the tools", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(3), is_error: false })
  const edit = { file_path: "a.py", old_string: `${"x".repeat(200)}`, new_string: "y" }
  serverSays(w, { kind: "tool_call", id: "t2", name: "Edit", input: edit })
  serverSays(w, { kind: "tool_result", id: "t2", output: "ok", is_error: false })
  press(w.app, ctrl("o"))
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
  press(w.app, ctrl("o"))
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
  const input = { command: "x".repeat(200) }
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input, view: viewOf("Bash", input) }, "")
  const head = view(p, 60, 10)[0]!
  expect(head).toContain("…")
  expect(head).toContain("· approval")
})

test("a copy's toast shows under the open pager", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(3), is_error: false })
  press(w.app, ctrl("o"))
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
  press(w.app, ctrl("o"))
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

test("text only removed or only added says its line endings and its last newline", () => {
  const edit = (old_string: string, new_string: string) => approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string, new_string } }, "").text()
  // Three deletions, three inserts: each draws its own page.
  for (const [a, b] of [["", "x"], ["x", ""]] as const) {
    const pages = ["abc", "abc\n", "abc\r\n"].map((t) => edit(a ? t : "", b ? t : ""))
    expect(new Set(pages).size).toBe(3)
  }
  expect(edit("abc\r\n", "")).toContain("the removed text: line endings: CRLF")
  expect(edit("abc", "")).toContain("the removed text: no newline at the end")
  expect(edit("", "a\r\nb\n")).toContain("the added text: line endings: mixed CRLF and LF")
  expect(edit("", "abc\n")).not.toContain("line endings")
  // Mixed endings, the new text with no break of its own.
  expect(edit("a\r\nb\n", "ab")).toContain("the old text's line endings: mixed CRLF and LF")
  expect(edit("a", "a\r\nb")).toContain("the new text's line endings: CRLF")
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
  // Two edits of one text that differ only in which line keeps its CRLF draw two pages.
  expect(edit("a\r\nb\r\n", "a\nb\r\n")).not.toBe(edit("a\r\nb\r\n", "a\r\nb\n"))
  expect(edit("a\r\nb\r\n", "a\nb\r\n")).toContain("CRLF ends the new text's line 2")
  expect(edit("a\r\nb\n", "a\nb\r\n")).toContain("CRLF ends the old text's line 1; CRLF ends the new text's line 2")
  // Every line CRLF ends, past the eighth too.
  const many = (last: string) => write(`${"x\r\n".repeat(20)}y\n${last}`)
  expect(many("z\r\n")).not.toBe(many("z\n"))
  expect(many("z\r\n")).toContain("CRLF ends its lines 1-20, 22")
  const notebook = (new_source: string) => approvalPage({ kind: "approval", requestId: "r", tool: "NotebookEdit", input: { notebook_path: "a.ipynb", new_source } }, "").text()
  expect(notebook("a\r\nb")).toContain("the new source: line endings: CRLF")
  expect(notebook("a\r\nb")).not.toBe(notebook("a\nb"))
  expect(notebook("a\nb\n")).toContain("the new source: ends in a newline")
  expect(notebook("a\nb\n")).not.toBe(notebook("a\nb"))
  // Endings that change still say whether both keep a final newline.
  expect(edit("a\r\nb\r\n", "a\nb\n")).toContain("both end in a final newline")
  expect(edit("a\r\nb\r\n", "a\nb\n")).not.toBe(edit("a\r\nb", "a\nb"))
})

test("a running tool's page says what it does not keep, and is made again when the result comes", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 420" } })
  serverSays(w, { kind: "tool_output", id: "t1", text: numbered(30) })
  press(w.app, ctrl("o"))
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
  const command = serverCutOf("[h7 cut] nothing was cut\n")
  const whole = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command } }, "")
  expect(whole.rows.filter((r) => r.mark)).toEqual([])
  const cut = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command }, cut: true }, "")
  expect(cut.rows.filter((r) => r.mark).map((r) => r.text)).toEqual([expect.stringContaining("The agent gets the whole input"), "[300 more bytes cut]"])
  expect(cut.text()).not.toContain("Claude")
  // In a diff too, after its sign.
  const edit = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a", old_string: "a", new_string: serverCutOf("b\n") }, cut: true }, "")
  expect(edit.rows.filter((r) => r.mark === "h7").map((r) => r.text)).toEqual([expect.stringContaining("The agent gets the whole input"), "+ [300 more bytes cut]"])
  // Not a note the server did not add: one in the middle, or after text it did not cut.
  const posed = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "echo\n[300 more bytes cut]\nmore\n[9 more bytes cut]" }, cut: true }, "")
  expect(posed.rows.filter((r) => r.mark).map((r) => r.text)).toEqual([expect.stringContaining("The agent gets the whole input")])
})

test("a lone cut note in a tool's input or output is the tool's, unless the server cut that string", () => {
  const output = "before\n[300 more bytes cut]\nafter"
  const marked = (t: Tool) => toolPage(t, "").rows.filter((r) => r.mark === "h7").map((r) => r.text)
  expect(marked(bash(output))).toEqual([])
  expect(marked({ ...bash("ok"), input: { command: "echo\n[300 more bytes cut]" } })).toEqual([])
  expect(marked(bash(serverCutOf("a\n")))).toEqual(["[300 more bytes cut]"])
  // A tool's input has no h7_cut stub: one there is the agent's.
  expect(marked({ ...bash("ok"), name: "mcp__x__y", input: { h7_cut: "made up" } })).toEqual([])
  // As JSON, only the row of the string the server cut, to its end.
  const json = marked({ ...bash("ok"), name: "mcp__x__y", input: { a: serverCutOf("x"), b: "\n[300 more bytes cut]" } })
  expect(json).toHaveLength(1)
  expect(json[0]).toStartWith('  "a": "x')
})

test("an approval that comes while the pager is open says so under it", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: numbered(3), is_error: false })
  press(w.app, ctrl("o"))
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

test("a running tool's blank last lines show; a cut insertion's note says nothing of its endings", () => {
  const live = toolPage({ ...bash(""), result: undefined, live: ["a", "", ""] }, "")
  expect(live.text()).toEndWith("output so far\na\n\n")
  const crlf = approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a", old_string: "a\n", new_string: serverCutOf("b\r\n".repeat(60)) }, cut: true }, "").text()
  expect(crlf).toContain("line endings change from LF to CRLF")
  expect(crlf).not.toContain("mixed")
  expect(crlf).not.toContain("newline")
  // A note after text too short to have been cut is not the server's.
  expect(serverCut(serverCutOf("x", 1))).toBe(true)
  expect(serverCut(`${"x".repeat(253)}\n[1 more bytes cut]`)).toBe(false)
})

test("copy drops the control characters a clipboard stops at, and keeps blank lines and spaces at the end", () => {
  const p = toolPage(bash("a\x00b\tc  \n\n\n"), "")
  expect(p.text()).toEndWith("output\nab\tc  \n\n")
})

test("search finds and lights the hit where lowercasing makes a character longer", () => {
  const p = new Pager("t", [{ text: "İİ needle" }])
  view(p, 40, 10)
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) p.key(k, 8)
  expect(p.hits()).toEqual([{ row: 0, at: 3 }])
  const lit = p.view(40, 10).flat().filter((s) => s.style?.bg === "sel_bg")
  expect(lit.map((s) => s.text)).toEqual(["needle"])
  // A final sigma is a sigma.
  const greek = new Pager("t", [{ text: "ΚΟΣ" }])
  greek.query = "ος"
  expect(greek.hits()).toEqual([{ row: 0, at: 1 }])
  // And a query of such a character lights only it.
  p.query = "i̇"
  const one = p.view(40, 10).flat().filter((s) => s.style?.bg === "sel_bg")
  expect(one.map((s) => s.text)).toEqual(["İ", "İ"])
})

test("a hit stays on screen in a window one or two rows tall", () => {
  for (const rows of [3, 4]) {
    const p = new Pager("t", numbered(10).split("\n").map((text) => ({ text })))
    view(p, 40, rows)
    for (const k of [char("/"), ...[..."line 7"].map((c) => char(c)), key("enter")]) p.key(k, rows - 2)
    expect(view(p, 40, rows).slice(1, -1).join("\n")).toContain("line 7")
  }
})

test("a long page's gutter and text fit a narrow window, nothing cut", () => {
  const p = new Pager("t", Array.from({ length: 10000 }, (_, i) => ({ text: `row-${i + 1}` })))
  const body = p.view(10, 8).slice(1, -1).map(plain)
  for (const r of body) expect(width(r)).toBeLessThanOrEqual(10)
  // Row 1's text, whole, over its two screen rows.
  expect(body.slice(0, 2).map((r) => r.slice(7).trimEnd()).join("")).toBe("row-1")
})

test("an open tool whose id came twice shows, follows and steps from the one opened", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "same", name: "Bash", input: { command: "echo first" } })
  serverSays(w, { kind: "tool_result", id: "same", output: "first", is_error: false })
  serverSays(w, { kind: "tool_call", id: "same", name: "Bash", input: { command: "echo second" } })
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("echo second")
  serverSays(w, { kind: "tool_output", id: "same", text: "more\n" })
  expect(w.app.pager?.text()).toContain("echo second")
  expect(w.app.pager?.text()).toContain("more")
  press(w.app, key("left"))
  expect(w.app.pager?.text()).toContain("echo first")
  press(w.app, key("right"))
  expect(w.app.pager?.text()).toContain("echo second")
})

test("switching to another thread closes an approval's page: its card is not the new thread's", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "codex-n1", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  press(w.app, "down")
  press(w.app, ctrl("o"))
  expect(w.app.pager?.card?.requestId).toBe("codex-n1")
  const app = w.app as unknown as { show(session: unknown, transcript: unknown[]): void }
  app.show({ ...w.app.session!, session_id: "other", busy: true, waiting: true }, [{ kind: "approval_needed", request_id: "codex-n1", tool: "Bash", input: { command: "rm x" } }])
  expect(w.app.pager).toBeUndefined()
  expect(frameText(screen(w.app, 80, 24)).join("\n")).toContain("rm x")
  // The same request id there is another card: it starts on its first option.
  expect(w.app.cardChoice).toBe(0)
})

test("a request sent again with its id replaces the card: the old one's typed allow does not carry over", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  press(w.app, ctrl("o"))
  const page = w.app.pager!
  press(w.app, char("q"))
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -rf /" }, cut: true })
  // One card, the new one, its guard started again.
  expect(w.app.cards).toHaveLength(1)
  expect((w.app.cards[0] as { input: unknown }).input).toEqual({ command: "rm -rf /" })
  expect(w.app.guardLeft()).toBeGreaterThan(0)
  w.advance(GUARD_MS)
  press(w.app, key("enter"))
  await Bun.sleep(20)
  // It is cut: Enter asks for allow typed, and sends nothing.
  expect(sent(w, "session.approve")).toEqual([])
  expect(frameText(screen(w.app, 80, 24)).join("\n")).toContain("Type allow")
  // The old card's page says it no longer waits.
  w.app.openPager(page)
  expect(page.tag).toBe("no longer waiting")
})

test("a replaced request's typed confirmation goes with its card", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "echo hi" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, char("y"))
  type(w.app, "allow")
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -rf /" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
})

test("on rejoin, a card whose request now asks another thing is a new card", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "echo hi" }, cut: true })
  w.advance(GUARD_MS)
  press(w.app, char("y"))
  type(w.app, "allow")
  const app = w.app as unknown as { show(session: unknown, transcript: unknown[]): void }
  const session = { ...w.app.session!, busy: true, waiting: true }
  app.show(session, [{ kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -rf /" }, cut: true }])
  expect((w.app.cards[0] as { confirm?: unknown }).confirm).toBeUndefined()
  w.advance(GUARD_MS)
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
  // The same cut request again may be another one cut the same: what was typed goes.
  type(w.app, "allow")
  app.show(session, [{ kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -rf /" }, cut: true }])
  expect((w.app.cards[0] as { confirm?: unknown }).confirm).toBeUndefined()
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
})

test("another thread's card with the same request id waits out the guard", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "codex-n1", tool: "Bash", input: { command: "ls" } })
  w.advance(GUARD_MS)
  expect(w.app.guardLeft()).toBe(0)
  const app = w.app as unknown as { show(session: unknown, transcript: unknown[]): void }
  app.show({ ...w.app.session!, session_id: "other", busy: true, waiting: true }, [{ kind: "approval_needed", request_id: "codex-n1", tool: "Bash", input: { command: "rm x" } }])
  expect(w.app.guardLeft()).toBeGreaterThan(0)
  press(w.app, key("enter"))
  await Bun.sleep(20)
  expect(sent(w, "session.approve")).toEqual([])
})

test("an edit of 750k lines draws in the box, its page and the chat, no stack overflow", () => {
  const input = { file_path: "a.txt", old_string: "x", new_string: Array.from({ length: 750000 }, (_, i) => `l${i}`).join("\n") }
  const card = { kind: "approval" as const, requestId: "r", tool: "Edit", input }
  expect(approvalBox(card, 0, 80).length).toBeGreaterThan(0)
  expect(approvalPage(card, "").view(80, 24)).toHaveLength(24)
  const tool: Tool = { id: "t", name: "Edit", input, result: { output: "ok", isError: false }, ended: true }
  expect(toolRows(tool, "", 80, true).length).toBeGreaterThan(0)
  // About 4 s on a quiet machine: more under the whole suite.
}, 30000)

test("in a short window the typed allow shows over the next ask's line", async () => {
  w = await world()
  const scopes: ("session" | "folder" | "global")[] = ["session", "folder", "global"]
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "first" }, cut: true, always: "first", always_scopes: scopes })
  serverSays(w, { kind: "approval_needed", request_id: "p2", tool: "Bash", input: { command: "second" } })
  w.advance(GUARD_MS)
  press(w.app, char("4"))
  type(w.app, "allow")
  const shown = frameText(screen(w.app, 80, 10)).join("\n")
  expect(shown).toContain("❯ allow")
  expect(shown).toContain("Everywhere: yes")
  // The top edge still says another waits.
  expect(shown).toContain("1 of 2")
})

test("an approval's page draws a lone CR, tabs, bidi and zero-width characters as escapes", () => {
  const card = { kind: "approval" as const, requestId: "r", tool: "Bash", input: { command: "echo a\rb \u202Eevil\u200B\tx" } }
  const page = approvalPage(card, "")
  const rows = view(page, 80, 12)
  expect(rows.join("\n")).toContain("echo a\\rb <U+202E>evil<U+200B>\\tx")
  // A row first says how many.
  expect(rows.join("\n")).toContain("4 characters that do not show")
  // A CRLF is the line's ending, which a note says; not an escape.
  const crlf = approvalPage({ ...card, input: { command: "a\r\nb" } }, "")
  expect(view(crlf, 80, 12).join("\n")).not.toContain("\\r")
  // A tool's own page draws them as before.
  expect(view(toolPage({ id: "t", name: "Bash", input: { command: "a\tb" }, ended: false }, ""), 80, 12).join("\n")).toContain("a    b")
})

test("a space where a row breaks starts the next row: none is lost", () => {
  const p = new Pager("t", [{ text: `${"a".repeat(10)} ${"b".repeat(5)}` }])
  // Ten columns of text: the gutter takes five.
  const rows = view(p, 15, 6).slice(1, -1).map((r) => r.slice(5))
  expect(rows.slice(0, 2).join("")).toBe(`${"a".repeat(10)} ${"b".repeat(5)}`)
})

test("backspace in the search takes the last character whole, an emoji too", () => {
  const p = new Pager("t", [{ text: "x" }])
  p.key(char("/"))
  p.key(char("a"))
  p.key(char("😀"))
  p.key(key("backspace"))
  expect(p.typing).toBe("a")
})

test("a hit on screen stays on screen when the window narrows", () => {
  const long = `${"word ".repeat(200)}needle`
  const p = new Pager("t", [...numbered(3).split("\n").map((text) => ({ text })), { text: long }, ...numbered(40).split("\n").map((text) => ({ text }))])
  view(p, 200, 12)
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) p.key(k, 10)
  expect(view(p, 200, 12).join("\n")).toContain("needle")
  expect(view(p, 40, 12).join("\n")).toContain("needle")
})

test("a hit at the end stays on screen when the window narrows and the end moves", () => {
  const p = new Pager("t", [...numbered(30).split("\n").map((text) => ({ text })), { text: "needle" }, { text: "word ".repeat(100) }])
  view(p, 200, 12)
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) p.key(k, 10)
  expect(view(p, 200, 12).join("\n")).toContain("needle")
  expect(view(p, 40, 12).join("\n")).toContain("needle")
})

test("each row's hits are found once per query, not once per row drawn", () => {
  const p = new Pager("t", Array.from({ length: 10000 }, (_, i) => ({ text: `row ${i}` })))
  p.query = "x".repeat(2000)
  const start = performance.now()
  p.view(80, 24)
  expect(p.hits()).toEqual([])
  expect(performance.now() - start).toBeLessThan(1000)
})

test("live output the server cut ends in its note, marked as H7's, and the next output starts a new row", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "make" } })
  serverSays(w, { kind: "tool_output", id: "t1", text: serverCutOf("building") })
  serverSays(w, { kind: "tool_output", id: "t1", text: "next\n" })
  press(w.app, ctrl("o"))
  const rows = w.app.pager!.rows
  expect(rows.find((r) => r.text === "[300 more bytes cut]")?.mark).toBe("h7")
  expect(rows.at(-1)?.text).toBe("next")
  // Printed by a tool, the same text is not H7's.
  serverSays(w, { kind: "tool_output", id: "t1", text: "[5 more bytes cut]\n" })
  expect(w.app.pager!.rows.at(-1)?.mark).toBeUndefined()
})

test("back in the same thread, a subagent's tool page closes: the main chat's tool with its id is another", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "echo main" } })
  serverSays(w, { kind: "agent", agent: { id: "a1", n: 1, name: "helper", kind: "task", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  serverSays(w, { kind: "agent_event", agent_id: "a1", index: 0, event: { kind: "tool_call", id: "t1", name: "Bash", input: { command: "echo agent" } } })
  w.app.openAgent("a1")
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("echo agent")
  const app = w.app as unknown as { show(session: unknown, transcript: unknown[]): void }
  app.show({ ...w.app.session!, busy: true }, [{ kind: "tool_call", id: "t1", name: "Bash", input: { command: "echo main" } }])
  expect(w.app.pager).toBeUndefined()
})

// Round 5.

test("an approval's page draws variation selectors and Hangul fillers as escapes, and counts them", () => {
  const card = { kind: "approval" as const, requestId: "r", tool: "Bash", input: { command: "echo a\uFE0F\u{E0101} done\u3164x" } }
  const rows = view(approvalPage(card, ""), 80, 12).join("\n")
  expect(rows).toContain("echo a<U+FE0F><U+E0101> done<U+3164>x")
  expect(rows).toContain("3 characters that do not show")
})

test("an approval's command says its line endings, and a mixed Write which lines end in CRLF", () => {
  const card = { kind: "approval" as const, requestId: "r", tool: "Bash", input: { command: "a\r\nb" } }
  expect(view(approvalPage(card, ""), 80, 12).join("\n")).toContain("the command: line endings: CRLF")
  // An LF command, as most are, has no note: nor one for its missing final newline.
  const lf = view(approvalPage({ ...card, input: { command: "a\nb" } }, ""), 80, 12).join("\n")
  expect(lf).not.toContain("line endings")
  expect(lf).not.toContain("newline")
  const write = approvalPage({ ...card, tool: "Write", input: { file_path: "x", content: "a\r\nb\nc\r\nd\n" } }, "")
  expect(view(write, 120, 12).join("\n")).toContain("line endings: mixed CRLF and LF; CRLF ends its lines 1, 3")
})

test("the approval box offers ctrl+o for an input it does not draw", () => {
  const box = (tool: string, input: unknown) => approvalBox({ kind: "approval", requestId: "r", tool, input, view: viewOf(tool, input) }, 0, 80).map(plain).join("\n")
  // A bare string to an unknown tool: drawn, not only the tool's name.
  expect(box("Frob", "rm -rf /")).toContain("rm -rf /")
  // A list, or a pattern of several lines, shows only in part.
  expect(box("TodoWrite", { todos: [{ content: "a", status: "pending" }] })).toContain("ctrl+o see all")
  expect(box("Grep", { pattern: "a\nb" })).toContain("ctrl+o see all")
  expect(box("Grep", { pattern: "ab" })).not.toContain("ctrl+o")
  // A character it does not draw.
  expect(box("Bash", { command: "ls\u200B -la" })).toContain("ctrl+o see all")
  expect(box("Bash", { command: "ls -la" })).not.toContain("ctrl+o")
  // An emoji's variation selector and joiners are how it is drawn: not escapes.
  for (const emoji of ["\u2764\uFE0F", "\u{1F468}\u200D\u{1F4BB}", "\u{1F3F3}\uFE0F\u200D\u{1F308}"]) {
    expect(box("Bash", { command: `echo ${emoji}` })).not.toContain("ctrl+o")
    expect(view(approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: `echo ${emoji}` } }, ""), 80, 12).join("\n")).not.toContain("<U+")
  }
  // A joiner or selector not in an emoji still is.
  expect(box("Bash", { command: "a\u200Db" })).toContain("ctrl+o see all")
  expect(box("Bash", { command: "a\uFE0F" })).toContain("ctrl+o see all")
  expect(box("Bash", { command: "\u{1F468}\u200D" })).toContain("ctrl+o see all")
})

test("in a short window a cut approval keeps its cut note, its options, and the keys that answer", async () => {
  w = await world()
  const scopes: ("session" | "folder" | "global")[] = ["session", "folder", "global"]
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "x\n".repeat(30) }, cut: true, always: "x", always_scopes: scopes })
  w.advance(GUARD_MS)
  const shown = frameText(screen(w.app, 80, 10)).join("\n")
  expect(shown).toContain("[h7 cut] not all of the input is shown")
  expect(shown).toContain("❯ 1. Yes")
  const taller = frameText(screen(w.app, 80, 15)).join("\n")
  expect(taller).toContain("[h7 cut] this input was too large")
  expect(taller).toContain("1. Yes")
  expect(taller).toContain("5. No")
  // Typing allow in a narrow window: the key that answers stays on the edge.
  press(w.app, char("1"))
  const narrow = frameText(screen(w.app, 25, 10)).join("\n")
  expect(narrow).toContain("enter allow")
  expect(narrow).toContain("❯")
  // What to type stays too, above the prompt, said short.
  expect(narrow).toContain("allow: Yes, this once")
  const short = frameText(screen(w.app, 80, 10)).join("\n")
  expect(short).toContain("Type allow to answer: Yes, this once")
  expect(short).toContain("❯")
  expect(frameText(screen(w.app, 80, 11)).join("\n")).toContain("Type allow and press enter")
})

test("a reconnect keeps an approval's edit while the replay replaces its request and ends with the same one", async () => {
  w = await world()
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Write", input: { file_path: "x", content: "abc" } })
  w.advance(5 * GUARD_MS)
  press(w.app, char("e"))
  expect(w.app.editing).toBe("r1")
  const app = w.app as unknown as { show(session: unknown, transcript: unknown[]): void }
  // As the server replays them: with their views.
  app.show(
    { ...w.app.session!, busy: true, waiting: true },
    [
      { kind: "approval_needed", request_id: "r1", tool: "Write", input: { file_path: "x", content: "other" } },
      { kind: "approval_needed", request_id: "r1", tool: "Write", input: { file_path: "x", content: "abc" } },
    ].map((e) => withView(e as Event, w!.app.transcript.cwd)),
  )
  expect(w.app.editing).toBe("r1")
})

test("a reconnect keeps an approval's edit when the replay has an earlier turn's end", async () => {
  for (const end of [{ kind: "turn_ended", context_used: 0, context_window: 0, cost_usd: 0 }, { kind: "ended", reason: "done" }]) {
    w?.close()
    w = await world()
    serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Write", input: { file_path: "x", content: "abc" } })
    w.advance(5 * GUARD_MS)
    press(w.app, char("e"))
    expect(w.app.editing).toBe("r1")
    const app = w.app as unknown as { show(session: unknown, transcript: unknown[]): void }
    app.show({ ...w.app.session!, busy: true, waiting: true }, [end, withView({ kind: "approval_needed", request_id: "r1", tool: "Write", input: { file_path: "x", content: "abc" } }, w.app.transcript.cwd)])
    expect(w.app.editing).toBe("r1")
  }
})

test("a tool's page shows the patch Codex asked about, not its first draft", () => {
  const t = new Transcript()
  t.apply({ kind: "tool_call", id: "p", name: "Patch", input: { changes: [{ path: "notes", diff: "first\n" }] } })
  t.apply({ kind: "approval_needed", request_id: "codex-n2", tool: "Patch", tool_use_id: "p", input: { changes: [{ path: "notes", diff: "revised\n" }], reason: "Add notes" } })
  const tool = (t.items[0] as Extract<(typeof t.items)[number], { kind: "tool" }>).tool
  expect(tool.input).toEqual({ changes: [{ path: "notes", diff: "revised\n" }] })
  // A cut input is not what the tool was given.
  t.apply({ kind: "approval_needed", request_id: "codex-n3", tool: "Patch", tool_use_id: "p", input: { changes: "[cut]" }, cut: true })
  expect(tool.input).toEqual({ changes: [{ path: "notes", diff: "revised\n" }] })
  // Its page says the input may be an earlier draft.
  expect(toolPage(tool, "").text()).toContain("this may be an earlier draft")
  // A whole ask after it: the input is what was asked again.
  t.apply({ kind: "approval_needed", request_id: "codex-n4", tool: "Patch", tool_use_id: "p", input: { changes: [{ path: "notes", diff: "third\n" }] } })
  expect(toolPage(tool, "").text()).not.toContain("earlier draft")
})

test("an open tool page shows the patch Codex revised when it asks", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "p", name: "Patch", input: { changes: [{ path: "notes", diff: "first\n" }] } })
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("first")
  serverSays(w, { kind: "approval_needed", request_id: "codex-n2", tool: "Patch", tool_use_id: "p", input: { changes: [{ path: "notes", diff: "revised\n" }] } })
  expect(w.app.pager?.text()).toContain("revised")
  expect(w.app.pager?.text()).not.toContain("first")
})

test("by keyboard alone: ctrl+o pages the newest tool's output, alt+o unfolds the tools, and only ctrl+o is H7's", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "seq 3" } })
  serverSays(w, { kind: "tool_result", id: "t1", output: "1\n2\n3\n", is_error: false })
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("seq 3")
  expect(w.app.pager?.text()).toContain("3")
  press(w.app, char("q"))
  expect(w.app.pager).toBeUndefined()
  press(w.app, char("o", { alt: true }))
  expect(w.app.pager).toBeUndefined()
  expect(w.app.expanded.size).toBeGreaterThan(0)
  expect(keyReserved("ctrl+o")).toBe(true)
  expect(keyReserved("alt+o")).toBe(false)
})

test("an open tool page says its input may be a draft once an ask too large to send whole comes", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "p", name: "Patch", input: { changes: [{ path: "notes", diff: "first\n" }] } })
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).not.toContain("earlier draft")
  serverSays(w, { kind: "approval_needed", request_id: "codex-n2", tool: "Patch", tool_use_id: "p", input: { changes: "[cut]" }, cut: true })
  expect(w.app.pager?.text()).toContain("this may be an earlier draft")
})

test("search finds the escapes an approval's page draws", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "a\tb\u200Bc" } }, "")
  // The command's row: the note above it shows escapes too.
  const command = p.text().split("\n").length - 1
  const search = (q: string) => {
    for (const k of [char("/"), ...[...q].map((c) => char(c)), key("enter")]) p.key(k, 10)
    return p.hits().filter((h) => h.row === command)
  }
  expect(search("\\t")).toEqual([{ row: command, at: 1 }])
  expect(search("u+200b")).toEqual([{ row: command, at: 3 }])
  // A hit across an escape and the text after it.
  expect(search("\\tb")).toEqual([{ row: command, at: 1 }])
})

test("a failed edit says its line is not known", () => {
  const tool: Tool = { id: "t", name: "Edit", input: { file_path: "a.txt", old_string: "x", new_string: "y" }, result: { output: "String not found", isError: true }, ended: true }
  const text = toolPage(tool, "").text()
  expect(text).toContain("@@ line not known")
  expect(text).not.toContain("@@ line 1")
  // A deletion that worked: its text is gone, so where it was is not known either.
  const deleted = toolPage({ ...tool, input: { file_path: "a.txt", old_string: "x\n", new_string: "" }, result: { output: "The file a.txt has been updated.", isError: false } }, "").text()
  expect(deleted).toContain("@@ line not known")
  expect(deleted).not.toContain("@@ line 1")
})

test("a finished edit whose line no output or file gives says its line is not known", () => {
  const tool: Tool = { id: "t", name: "Edit", input: { file_path: "gone.txt", old_string: "x", new_string: "y" }, result: { output: "The file gone.txt has been updated.", isError: false }, ended: true }
  const text = toolPage(tool, "").text()
  expect(text).toContain("@@ line not known")
  expect(text).not.toContain("@@ line 1")
  // The output's numbers still say where.
  const numbered = toolPage({ ...tool, result: { output: "    41\ty", isError: false } }, "").text()
  expect(numbered).toContain("@@ line 41")
})

test("an edit at line 1000 one column too wide for its row says ctrl+o shows it", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-pager-"))
  const old = `${"a".repeat(25)}1`
  writeFileSync(join(dir, "big.txt"), `${"line\n".repeat(999)}${old}\n`)
  const card = { kind: "approval" as const, requestId: "r", tool: "Edit", input: { file_path: join(dir, "big.txt"), old_string: old, new_string: `${"a".repeat(25)}2` } }
  const rows = approvalBox(card, 0, 40, dir, 30).map((l) => plain(l))
  expect(rows.some((r) => r.includes("1000 -"))).toBe(true)
  expect(rows.at(-1)).toContain("ctrl+o")
})

test("long runs of spaces in an approval are drawn in time", () => {
  const spaces = " ".repeat(200_000)
  const started = performance.now()
  const card = { kind: "approval" as const, requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string: `a${spaces}b`, new_string: `a${spaces}c` } }
  approvalBox(card, 0, 80, "", 30)
  view(approvalPage(card, ""), 80, 12)
  expect(performance.now() - started).toBeLessThan(2000)
})

test("in a narrow, short window, typing allow still shows which answer it gives", async () => {
  const card = { kind: "approval" as const, requestId: "r", tool: "Bash", input: { command: "x\n".repeat(30) }, cut: true, always: "x", always_scopes: ["session", "folder", "global"] as ("session" | "folder" | "global")[] }
  const shown = (scope: "session" | "folder" | "global") =>
    approvalBox({ ...card, confirm: { typed: "", answer: "always", scope } }, 0, 24, "", 4).map((l) => plain(l)).join("\n")
  expect(shown("folder")).toContain("In this folder")
  expect(shown("global")).toContain("Everywhere")
  expect(shown("session")).toContain("This session")
})

test("a search hit stays on screen when a running tool's full output replaces its tail", () => {
  const live: Tool = { id: "t1", name: "Bash", input: { command: "make" }, live: ["a", "needle", "b"], liveCut: 200, ended: false }
  const before = toolPage(live, "")
  view(before, 60, 12)
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) before.key(k, 10)
  expect(view(before, 60, 12).join("\n")).toContain("needle")
  const done = toolPage({ ...live, result: { output: `${numbered(200)}\na\nneedle\nb`, isError: false } }, "")
  done.follow(before)
  const rows = view(done, 60, 12).join("\n")
  expect(rows).toContain("needle")
  expect(rows).toContain("1/1")
  // The line it was on went on: the hit is still the one shown.
  const growing = toolPage({ ...live, live: ["a", "needle"] }, "")
  view(growing, 60, 12)
  for (const k of [char("/"), ...[..."needle"].map((c) => char(c)), key("enter")]) growing.key(k, 10)
  const grown = toolPage({ ...live, result: { output: `${numbered(200)}\na\nneedle complete`, isError: false } }, "")
  grown.follow(growing)
  expect(view(grown, 60, 12).join("\n")).toContain("needle complete")
})

test("a search hit next to an emoji's joiner draws the emoji, not an escape", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "echo \u{1F468}\u200D\u{1F4BB} \u2764\uFE0F" } }, "")
  for (const q of ["\u{1F468}", "\u2764"]) {
    for (const k of [char("/"), ...[...q].map((c) => char(c)), key("enter")]) p.key(k, 10)
    expect(p.hits().length).toBeGreaterThan(0)
    expect(view(p, 80, 12).join("\n")).not.toContain("<U+")
  }
})

test("stepping from a main-chat tool stays in the main chat while a subagent's is in view", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "m1", name: "Bash", input: { command: "echo main one" } })
  serverSays(w, { kind: "tool_call", id: "m2", name: "Bash", input: { command: "echo main two" } })
  serverSays(w, { kind: "agent", agent: { id: "a1", n: 1, name: "helper", kind: "task", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  serverSays(w, { kind: "agent_event", agent_id: "a1", index: 0, event: { kind: "tool_call", id: "s1", name: "Bash", input: { command: "echo agent" } } })
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("echo main two")
  ;(w.app as unknown as { viewing: string }).viewing = "a1"
  press(w.app, key("left"))
  expect(w.app.pager?.text()).toContain("echo main one")
})

test("in a window too narrow for a subagent's view, a click on a cut row opens the main chat's tool", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "m1", name: "Bash", input: { command: "echo main" } })
  serverSays(w, { kind: "agent", agent: { id: "a1", n: 1, name: "helper", kind: "task", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  serverSays(w, { kind: "agent_event", agent_id: "a1", index: 0, event: { kind: "tool_call", id: "s1", name: "Bash", input: { command: "echo agent" } } })
  ;(w.app as unknown as { viewing: string }).viewing = "a1"
  const at = w.app.transcript.items.findIndex((i) => i.kind === "tool")
  screen(w.app, 15, 24)
  w.app.click(at, true)
  expect(w.app.pager?.text()).toContain("echo main")
  // Wide enough, the subagent's chat is drawn and clicked.
  press(w.app, char("q"))
  screen(w.app, 80, 24)
  w.app.click(0, true)
  expect(w.app.pager?.text()).toContain("echo agent")
})

test("in a window too small for a subagent's view, keys go to the main chat it draws", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "m1", name: "Bash", input: { command: "echo main" } })
  serverSays(w, { kind: "agent", agent: { id: "a1", n: 1, name: "helper", kind: "task", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  serverSays(w, { kind: "agent_event", agent_id: "a1", index: 0, event: { kind: "tool_call", id: "s1", name: "Bash", input: { command: "echo agent" } } })
  ;(w.app as unknown as { viewing: string }).viewing = "a1"
  screen(w.app, 15, 6)
  // Ctrl+O: the main chat's newest tool, not the hidden subagent's.
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("echo main")
  press(w.app, char("q"))
  // Ctrl+O on the main chat's approval: its page.
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo asked" } })
  press(w.app, ctrl("o"))
  expect(w.app.pager?.text()).toContain("echo asked")
})

test("in a window too small for a subagent's view, a main approval waits out the guard", async () => {
  w = await world()
  serverSays(w, { kind: "agent", agent: { id: "a1", n: 1, name: "helper", kind: "task", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  ;(w.app as unknown as { viewing: string }).viewing = "a1"
  screen(w.app, 15, 6)
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo asked" } })
  expect(w.app.guardLeft()).toBeGreaterThan(0)
  // A reflex Enter does not answer it.
  press(w.app, key("enter"))
  expect(w.app.cards.length).toBe(1)
})

test("a main approval hidden by a subagent's view when the window widens waits out the guard again when it narrows", async () => {
  w = await world()
  serverSays(w, { kind: "agent", agent: { id: "a1", n: 1, name: "helper", kind: "task", state: "running", started_at: 0, tools: 0, tokens: 0, todos: [] } })
  ;(w.app as unknown as { viewing: string }).viewing = "a1"
  screen(w.app, 15, 6)
  serverSays(w, { kind: "approval_needed", request_id: "p1", tool: "Bash", input: { command: "echo asked" } })
  w.advance(GUARD_MS)
  expect(w.app.guardLeft()).toBe(0)
  // Wide enough: the subagent's view hides the card.
  screen(w.app, 80, 24)
  w.advance(GUARD_MS)
  // Narrow again: the card is back, and a reflex Enter does not answer it.
  screen(w.app, 15, 6)
  expect(w.app.guardLeft()).toBeGreaterThan(0)
  press(w.app, key("enter"))
  expect(w.app.cards.length).toBe(1)
})

test("a drag in the pager leaves the chat following", async () => {
  w = await world()
  serverSays(w, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "echo" } })
  press(w.app, ctrl("o"))
  const hold = w.app.scroll.hold.bind(w.app.scroll)
  let held = false
  w.app.scroll.hold = () => {
    held = true
    hold()
  }
  w.app.dragged()
  expect(held).toBe(false)
  press(w.app, key("escape"))
  w.app.dragged()
  expect(held).toBe(true)
})

test("an approval page shows a space that ends a line", () => {
  const edit = (old_string: string, new_string: string) => approvalPage({ kind: "approval", requestId: "r", tool: "Edit", input: { file_path: "a.txt", old_string, new_string } }, "")
  const p = edit("x ", "x")
  expect(view(p, 80, 12).join("\n")).toContain("x<U+0020>")
  expect(p.text()).toContain("1 character that does not show")
  expect(view(p, 80, 12)).not.toEqual(view(edit("x", "x"), 80, 12))
  // A space inside a line draws as itself.
  expect(view(edit("a b", "a  b"), 80, 12).join("\n")).not.toContain("<U+0020>")
  // A blank line is signed alone: no space after its sign to reveal.
  const blank = edit("a\n\nb", "a\n\nc")
  expect(view(blank, 80, 12).join("\n")).not.toContain("<U+0020>")
  expect(blank.text()).not.toContain("do not show")
  expect(blank.text()).toContain("-\n")
  // A real space at a line's end is still shown, and the sign's space is not.
  const space = edit("a\n \nb", "a\n\nb")
  expect(view(space, 80, 12).join("\n")).toContain("- <U+0020>\n")
  expect(space.text()).toContain("1 character that does not show")
})

test("search on a line of many tabs takes time in step with its length", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "\t".repeat(60000) } }, "")
  p.query = "t"
  const started = performance.now()
  view(p, 80, 12)
  expect(p.hits().length).toBeGreaterThanOrEqual(60000)
  expect(performance.now() - started).toBeLessThan(3000)
})

test("a pasted tab searches for the tab as the page draws it", () => {
  const p = approvalPage({ kind: "approval", requestId: "r", tool: "Bash", input: { command: "echo one\ttwo" } }, "")
  view(p, 80, 12)
  p.key(char("/"), 10)
  p.paste("one\ttwo")
  p.key(key("enter"), 10)
  expect(p.hits()).toHaveLength(1)
  const tool = toolPage({ id: "t", name: "Bash", input: { command: "x" }, result: { output: "one\ttwo", isError: false }, ended: true }, "")
  view(tool, 80, 12)
  tool.key(char("/"), 10)
  tool.paste("one\ttwo")
  tool.key(key("enter"), 10)
  expect(tool.hits()).toHaveLength(1)
})

test("tool output is joined mid-line only when the server grants output.delta", async () => {
  const one = await world()
  w = one
  expect(one.client.caps).toContain("output.delta")
  const live = () => {
    const item = one.app.transcript.items.find((i) => i.kind === "tool")
    return item?.kind === "tool" ? item.tool.live : undefined
  }
  serverSays(one, { kind: "tool_call", id: "t1", name: "Bash", input: { command: "make" } })
  for (const text of ["working", " 50%"]) serverSays(one, { kind: "tool_output", id: "t1", text })
  expect(live()).toEqual(["working 50%"])
  // An older server grants none: each event is whole lines.
  one.client.caps = []
  serverSays(one, { kind: "tool_call", id: "t2", name: "Bash", input: { command: "make" } })
  for (const text of ["working", "working 50%"]) serverSays(one, { kind: "tool_output", id: "t2", text })
  const item = one.app.transcript.items.findLast((i) => i.kind === "tool")
  expect(item?.kind === "tool" ? item.tool.live : undefined).toEqual(["working", "working 50%"])
})
