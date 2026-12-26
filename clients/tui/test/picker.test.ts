import { expect, test } from "bun:test"

import type { Chat, PickOption } from "../src/protocol"
import { Picker, ago, chatPicker } from "../src/state/picker"
import { Questions } from "../src/state/questions"
import { box } from "../src/ui/box"
import { questionBox } from "../src/ui/cards"
import { pickerBox, sameFolder } from "../src/ui/picker"
import { plain, span, width } from "../src/view/text"

const chat = (id: string, title: string): Chat => ({ id, title, cwd: "/work/demo", updated_at: Date.now(), pinned: false })

test("typing filters and resets the selection", () => {
  const picker = chatPicker([chat("a1", "Fix login"), chat("b2", "Plan release"), chat("c3", "Login page")])
  picker.moveBy(2)
  expect(picker.chosen()?.id).toBe("c3")
  picker.moveBy(5)
  expect(picker.chosen()?.id).toBe("c3")
  for (const c of "login") picker.typeChar(c)
  expect(picker.visible().map((c) => c.id)).toEqual(["a1", "c3"])
  expect(picker.chosen()?.id).toBe("a1")
  expect(picker.chosenIndex()).toBe(0)
  picker.backspace()
  expect(picker.filter).toBe("logi")
})

test("a chat's H7 name replaces its title in the filter", () => {
  const picker = chatPicker([{ ...chat("a1", "Fix login"), name: "Mine" }])
  picker.typeChar("m")
  expect(picker.visible().length).toBe(1)
})

const codex = { id: "codex", name: "Codex" }

test("the filter finds the chats of another agent by its name", () => {
  const picker = chatPicker([chat("a1", "Fix login"), { ...chat("b2", "Plan release"), backend: codex }])
  for (const c of "codex") picker.typeChar(c)
  expect(picker.visible().map((c) => c.id)).toEqual(["b2"])
})

/** The picker's rows for `chats`, `columns` wide, without the box. */
const chatRows = (chats: Chat[], columns: number) => {
  const rows = pickerBox({ kind: "chats", picker: chatPicker(chats) }, "/work/demo", columns).map((row) => plain(row))
  for (const row of rows) expect(width(row)).toBe(columns)
  return rows.slice(1, -1).map((row) => row.slice(2, -2))
}

test("a chat says which agent it runs on after its title; a Claude Code one says nothing", () => {
  const rows = chatRows([chat("a1", "Fix login"), { ...chat("b2", "Plan release"), backend: codex, pinned: true }], 80)
  expect(rows[0]).toMatch(/^❯ Fix login {2,}here +now ?$/)
  expect(rows[1]).toMatch(/^ {2}Plan release · Codex · pinned {2,}here +now ?$/)
})

test("in a narrow window the title gives way to the agent, and the columns stay in line", () => {
  const long = "Rewrite the parser so that nested arrays work"
  const wide = "解析器を書き直して入れ子の配列を直す"
  const plainChat = chat("a1", "Fix")
  for (const columns of [80, 60, 50]) {
    const rows = chatRows([plainChat, { ...chat("b2", long), backend: codex }, { ...chat("c3", wide), backend: codex }], columns)
    // The folder starts at the same cell on each row.
    const at = rows.map((row) => width(row.slice(0, row.indexOf("here"))))
    expect(at).toEqual([at[0]!, at[0]!, at[0]!])
    if (columns < 80) expect(rows[1]).toMatch(/^ {2}Rewrite.*… · Codex +here/)
    expect(rows[2]).toMatch(/^ {2}解析.* · Codex +here/)
  }
  // No room for four cells of title and three letters of a name: the title only.
  const [tight] = chatRows([{ ...chat("b2", long), backend: codex }], 38)
  expect(tight).toMatch(/^❯ Rewri… +here +now ?$/)
})

test("a long agent name is cut, by its width", () => {
  const named = (name: string) => ({ ...chat("a1", "Fix login"), backend: { id: "custom", name } })
  const rows = chatRows([named("My very own coding agent for work"), named("とても長い名前のエージェント"), named("two\nlines")], 80)
  expect(rows[0]).toMatch(/^❯ Fix login · My very own cod… +here/)
  expect(rows[1]).toMatch(/^ {2}Fix login · とても長い名前… +here/)
  expect(rows[2]).toMatch(/^ {2}Fix login · twolines +here/)
})

test("ages are short words", () => {
  const now = Date.now()
  expect(ago(now - 20_000, now)).toBe("now")
  expect(ago(now - 300_000, now)).toBe("5m")
  expect(ago(now - 7_200_000, now)).toBe("2h")
  expect(ago(now - 100_000_000, now)).toBe("yesterday")
  expect(ago(now - 200_000_000, now)).toBe("2d")
  expect(ago(now - 30 * 86_400_000, now)).toBe("4w")
})

test("single and multi-select answers, then the review", () => {
  const options = ["A", "B", "C"].map((label) => ({ label, description: "" }))
  const q = new Questions("r", [
    { question: "One?", header: "H", multi_select: false, options },
    { question: "Many?", header: "H", multi_select: true, options },
  ])
  q.moveBy(1)
  expect(q.choose()).toBe("stay")
  q.toggle()
  q.moveBy(2)
  q.toggle()
  expect(q.choose()).toBe("stay")
  expect(q.reviewing()).toBe(true)
  expect(q.answers).toEqual({ "One?": "B", "Many?": "A, C" })
  // Back to change one, then on to the review again.
  q.go(-1)
  expect(q.index).toBe(1)
  q.go(1)
  q.moveBy(1)
  expect(q.choose()).toBe("cancel")
  q.moveBy(-1)
  expect(q.choose()).toBe("submit")
})

test("Other takes a typed answer; one question goes at once", () => {
  const q = new Questions("r", [{ question: "Where?", header: "Location", multi_select: false, options: [{ label: "here", description: "" }] }])
  q.moveBy(5)
  expect(q.cursor).toBe(1)
  expect(q.choose()).toBe("stay")
  expect(q.typing).toBe("")
  for (const c of "only $X") q.type(c)
  q.type("backspace")
  expect(q.type("escape")).toBe("stay")
  expect(q.typing).toBeUndefined()
  q.choose()
  expect(q.typing).toBe("")
  for (const c of "there") q.type(c)
  expect(q.type("enter")).toBe("submit")
  expect(q.answers).toEqual({ "Where?": "there" })
})

// T4a-8: what is typed into a cut question's `Other` would answer the cut
// text; cut questions offer their options and Esc only.
test("a cut question has no Other", () => {
  const q = new Questions("r", [{ question: "Where?", header: "Location", multi_select: false, options: [{ label: "here", description: "" }] }], true)
  expect(q.choices()).toBe(1)
  q.moveBy(5)
  expect(q.cursor).toBe(0)
  expect(q.choose()).toBe("submit")
  expect(q.typing).toBeUndefined()
  expect(q.answers).toEqual({ "Where?": "here" })
})

test("a consent question too wide for the border is shown in full at 80 columns", () => {
  const title =
    "Let the evil plugin start Claude sessions in the background with your Claude account? They may run any tool without asking you."
  const options: PickOption[] = [{ label: "Allow", description: "it may start them from now on" }, { label: "Don't allow" }]
  const state = { kind: "pick" as const, uiId: "u1", title, picker: new Picker(options, () => true) }
  const rows = pickerBox(state, "/work", 80).map((row) => plain(row))
  expect(rows.every((row) => width(row) === 80)).toBe(true)
  const body = rows
    .slice(1, -1)
    .map((row) => row.slice(2, -2).trim())
    .join(" ")
  expect(body).toContain(title)
  expect(body.indexOf(title)).toBeLessThan(body.indexOf("1. Allow"))
})

test.if(process.platform === "win32")("a chat in the shown folder is `here`, however its folder is spelled", () => {
  const at = (cwd: string): Chat => ({ id: cwd, title: cwd, cwd, updated_at: 0, pinned: false })
  const chats = [at("C:\\code\\repo.worktrees\\feat-x"), at("C:\\code\\repo.worktrees\\feat-x\\"), at("C:\\code\\feat-y")]
  const state = { kind: "chats" as const, picker: chatPicker(chats) }
  for (const cwd of ["C:/code/repo.worktrees/feat-x", "C:\\code\\.\\repo.worktrees\\..\\repo.worktrees\\feat-x"]) {
    const rows = pickerBox(state, cwd, 80, 0).map((row) => plain(row))
    const folders = rows.slice(1, 4).map((row) => row.slice(2, -2).trimEnd().split(/\s{2,}/).at(-2))
    expect(folders).toEqual(["here", "here", "feat-y"])
  }
})

// The server ranks a window folder's chats first with `.` and `..` tidied away: they are `here` too.
test.if(process.platform !== "win32")("a chat in the shown folder is `here`, with `.` and `..` in its spelling", () => {
  const at = (cwd: string): Chat => ({ id: cwd, title: cwd, cwd, updated_at: 0, pinned: false })
  const chats = [at("/code/work"), at("/code/work/"), at("/code/other")]
  const state = { kind: "chats" as const, picker: chatPicker(chats) }
  for (const cwd of ["/code/work", "/code/./work/../work"]) {
    const rows = pickerBox(state, cwd, 80, 0).map((row) => plain(row))
    const folders = rows.slice(1, 4).map((row) => row.slice(2, -2).trimEnd().split(/\s{2,}/).at(-2))
    expect(folders).toEqual(["here", "here", "other"])
  }
})

test("folders are the same as each system spells them", () => {
  expect(sameFolder("C:\\code\\repo\\", "c:/code/repo", "win32")).toBe(true)
  expect(sameFolder("C:\\", "c:/", "win32")).toBe(true)
  // A share is not a folder on the current drive.
  expect(sameFolder("\\\\host\\share\\repo", "//HOST/share/repo/", "win32")).toBe(true)
  expect(sameFolder("\\\\host\\share\\repo", "\\host\\share\\repo", "win32")).toBe(false)
  expect(sameFolder("/work/a/", "/work/a", "linux")).toBe(true)
  // `.` and `..` go, as the server tidies a folder; `..` at the root stays there.
  expect(sameFolder("/work/../work", "/work", "linux")).toBe(true)
  expect(sameFolder("/work/./a/b/..", "/work/a", "darwin")).toBe(true)
  expect(sameFolder("/..", "/", "linux")).toBe(true)
  expect(sameFolder("C:\\work\\..\\work\\.", "c:/work", "win32")).toBe(true)
  expect(sameFolder("C:\\..", "C:\\", "win32")).toBe(true)
  expect(sameFolder("\\\\host\\share\\x\\..\\repo", "//host/share/repo", "win32")).toBe(true)
  expect(sameFolder("../a", "a", "linux")).toBe(false)
  expect(sameFolder("/work/a/..", "/work/b/..", "linux")).toBe(true)
  // On Unix a backslash is part of a name, case counts, and `/` is a folder.
  expect(sameFolder("/work/a\\b", "/work/a/b", "linux")).toBe(false)
  expect(sameFolder("/Work/a", "/work/a", "linux")).toBe(false)
  expect(sameFolder("/", "", "linux")).toBe(false)
  expect(sameFolder("/", "/", "linux")).toBe(true)
  expect(sameFolder("", "", "linux")).toBe(false)
  // macOS: `/` separates, and case does not count.
  expect(sameFolder("/Users/Me/Repo/", "/users/me/repo", "darwin")).toBe(true)
  expect(sameFolder("/work/a\\b", "/work/a/b", "darwin")).toBe(false)
})

test("a box title wider than the border is cut, not dropped", () => {
  const top = plain(box([], 30, { title: [span("Let the evil plugin turn approvals off?")] })[0]!)
  expect(width(top)).toBe(30)
  expect(top).toContain("Let the evil")
  expect(top).toContain("…")
})

test("ticks survive Tab, count as the answer, and the review needs every answer", () => {
  const options = ["A", "B", "C"].map((label) => ({ label, description: "" }))
  const q = new Questions("r", [
    { question: "Many?", header: "H", multi_select: true, options },
    { question: "One?", header: "H", multi_select: false, options },
  ])
  q.moveBy(1)
  q.toggle()
  // Shift+Tab on the first step does not move, so it keeps the ticks.
  q.go(-1)
  expect([...q.ticked]).toEqual([1])
  // Tab away keeps the ticks as the answer; back again shows them.
  q.go(1)
  expect(q.answers).toEqual({ "Many?": "B" })
  q.go(-1)
  expect([...q.ticked]).toEqual([1])
  // Skip the second question to the review: Submit goes to it instead.
  q.go(1)
  q.go(1)
  expect(q.reviewing()).toBe(true)
  expect(q.choose()).toBe("stay")
  expect(q.index).toBe(1)
  q.moveBy(2)
  expect(q.choose()).toBe("stay")
  expect(q.choose()).toBe("submit")
  expect(q.answers).toEqual({ "Many?": "B", "One?": "C" })
})

test("a single multi-select question keeps its ticks on Tab", () => {
  const options = ["A", "B"].map((label) => ({ label, description: "" }))
  const q = new Questions("r", [{ question: "Many?", header: "H", multi_select: true, options }])
  q.moveBy(1)
  q.toggle()
  q.moveBy(-1)
  q.go(1)
  expect(q.choose()).toBe("submit")
  expect(q.answers).toEqual({ "Many?": "B" })
})

// With another ask queued under it, a cut box put the cursor two rows low.
test("the Other cursor is on the typed row when the box is cut and another ask waits", () => {
  const options = ["A", "B", "C", "D"].map((label) => ({ label, description: "what it means" }))
  const q = new Questions("r", [{ question: "Which?", header: "H", multi_select: false, options }])
  q.moveBy(4)
  q.choose()
  for (const c of "mine") q.type(c)
  for (const queue of [undefined, { next: [span("next: agent 1 asks")] }]) {
    const drawn = questionBox(q, 60, 10, undefined, queue)!
    expect(plain(drawn.lines[drawn.cursor![1]]!)).toContain("5. mine")
  }
})

test("a multi-select answer typed into Other keeps the ticked options", () => {
  const options = ["A", "B", "C"].map((label) => ({ label, description: "" }))
  const q = new Questions("r", [{ question: "Which?", header: "Pick", multi_select: true, options }])
  q.toggle()
  q.moveBy(2)
  q.toggle()
  q.moveBy(1)
  expect(q.choose()).toBe("stay")
  for (const c of "D") q.type(c)
  expect(q.type("enter")).toBe("submit")
  expect(q.answers).toEqual({ "Which?": "A, C, D" })
})
