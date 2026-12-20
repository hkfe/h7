// What the approval box shows of a tool's input, and what the question
// box keeps in a short window.

import { expect, test } from "bun:test"
import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import type { Card } from "../src/state/app"
import { Questions } from "../src/state/questions"
import { approvalBox, questionBox } from "../src/ui/cards"
import { plain, span, width } from "../src/view/text"
import { diffRows, outcome } from "../src/view/tools"
import { viewOf } from "../mock/view"

type Approval = Extract<Card, { kind: "approval" }>
const box = (tool: string, input: unknown, cwd = "", rows = 30) =>
  approvalBox({ kind: "approval", requestId: "r", tool, input } as Approval, 0, 70, cwd, rows).map((l) => plain(l))

// An MCP tool's arguments were cut at 100 characters.
test("an MCP or unknown tool shows all of its input", () => {
  const body = "x".repeat(150)
  const rows = box("mcp__mail__send", { to: "a@example.com", body })
  const text = rows.join("\n").replace(/[│ \n]/g, "")
  expect(text).toContain(`"body":"${body}"`)
  expect(text).toContain('"to":"a@example.com"')
})

// A Codex patch showed only `a.rs +1 more`: no diff, no reason.
test("a Codex patch shows each file's diff and the reason", () => {
  const input = {
    changes: [
      { path: "/w/a.rs", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-old line\n+new line" },
      { path: "/w/b.rs", kind: { type: "add" }, diff: "+fresh" },
    ],
    reason: "needs write access",
  }
  const card = { kind: "approval", requestId: "r", tool: "Patch", input, view: viewOf("Patch", input, "/w") } as Approval
  const rows = approvalBox(card, 0, 70, "/w", 30).map(plain)
  for (const want of ["Edit files", "a.rs", "-old line", "+new line", "b.rs", "+fresh", "needs write access"])
    expect(rows.some((r) => r.includes(want))).toBe(true)
})

// A long reason was cut to one row, with no hint that more was hidden.
test("a Codex patch shows more of a long reason, and says when it is cut", () => {
  const reason = Array.from({ length: 60 }, (_, i) => `word${i}`).join(" ")
  const input = { changes: [{ path: "/w/a.rs", kind: { type: "update" }, diff: "-a\n+b" }], reason }
  const card = { kind: "approval", requestId: "r", tool: "Patch", input, view: viewOf("Patch", input, "/w") } as Approval
  const rows = approvalBox(card, 0, 70, "/w", 30).map(plain)
  expect(rows.some((r) => r.includes("word0"))).toBe(true)
  expect(rows.some((r) => r.includes("word20"))).toBe(true)
  expect(rows.at(-1)).toContain("e see all, edit")
  // No changes: the input is drawn as JSON, and a cut one says so too.
  const bare = { changes: [], note: Array.from({ length: 40 }, (_, i) => `n${i}`) }
  const none = { kind: "approval", requestId: "r", tool: "Patch", input: bare, view: viewOf("Patch", bare, "/w") } as Approval
  expect(approvalBox(none, 0, 70, "/w", 24).map(plain).at(-1)).toContain("e see all, edit")
})

// An ACP agent's raw input showed as its free-text title.
test("an ACP approval with raw input shows the input, not the agent's title", () => {
  const input = { input: 42, title: "Read the config" }
  const card = { kind: "approval", requestId: "r", tool: "Read", input, view: viewOf("Read", input) } as Approval
  const text = approvalBox(card, 0, 70, "", 30).map(plain).join("\n")
  expect(text).toContain('"input": 42')
  const bash = { input: "ls", title: "list everything" }
  const run = approvalBox({ kind: "approval", requestId: "r", tool: "Bash", input: bash, view: viewOf("Bash", bash) } as Approval, 0, 70, "", 30).map(plain)
  expect(run.some((r) => r.includes('"input": "ls"'))).toBe(true)
})

// An ACP read with an object raw input showed only the agent's title.
test("an ACP approval whose target is its title shows the other keys too", () => {
  for (const [tool, input, want] of [
    ["Read", { path: "/w/cfg.toml", title: "Read the config" }, '"path": "/w/cfg.toml"'],
    ["Grep", { query: "todo", title: "Find todos" }, '"query": "todo"'],
  ] as const) {
    const card = { kind: "approval", requestId: "r", tool, input, view: viewOf(tool, input) } as Approval
    expect(card.view?.target).toBe(input.title)
    expect(approvalBox(card, 0, 70, "", 30).map(plain).join("\n")).toContain(want)
  }
})

// The server cuts a target to 500 characters: a long URL lost its end.
test("a WebFetch approval shows all of a long URL, not the cut target", () => {
  const url = `https://example.com/${"a".repeat(1980)}END`
  const input = { url, prompt: "read it" }
  const card = { kind: "approval", requestId: "r", tool: "WebFetch", input, view: viewOf("WebFetch", input) } as Approval
  const tall = approvalBox(card, 0, 70, "", 80).map(plain)
  expect(tall.join("").replace(/[│ ]/g, "")).toContain(`${"a".repeat(1980)}END`)
  // Too long for the box: the hint says how to see all of it.
  const short = approvalBox(card, 0, 70, "", 24).map(plain)
  expect(short.at(-1)).toContain("e see all, edit")
  // A short URL is drawn as the target.
  const small = { url: "https://h7.dev" }
  const plainCard = { kind: "approval", requestId: "r", tool: "WebFetch", input: small, view: viewOf("WebFetch", small) } as Approval
  const rows = approvalBox(plainCard, 0, 70, "", 24).map(plain)
  expect(rows.some((r) => r.includes("  https://h7.dev"))).toBe(true)
  expect(rows.at(-1)).not.toContain("see all")
})

// An ACP edit has no file_path: it drew an empty path, +0 −0 and no diff.
test("an ACP edit with raw input shows the input, not an empty diff", () => {
  const input = { path: "/w/cfg.toml", title: "Edit the config" }
  const card = { kind: "approval", requestId: "r", tool: "Edit", input, view: viewOf("Edit", input) } as Approval
  const rows = approvalBox(card, 0, 70, "", 30).map(plain)
  expect(rows.join("\n")).toContain('"path": "/w/cfg.toml"')
  expect(rows.some((r) => r.includes("Do you want to make this edit?"))).toBe(true)
  expect(rows.some((r) => r.includes("+0"))).toBe(false)
  // Too long for the box: the hint says how to see all of it.
  const big = { path: "/w/cfg.toml", title: "Edit", lines: Array.from({ length: 40 }, (_, i) => `l${i}`) }
  const tall = { kind: "approval", requestId: "r", tool: "Edit", input: big, view: viewOf("Edit", big) } as Approval
  expect(approvalBox(tall, 0, 70, "", 24).map(plain).at(-1)).toContain("e see all, edit")
})

// A target that wraps past the room was cut with no hint.
test("a plain target cut by the room says how to see all of it", () => {
  const input = { url: `https://example.com/${"a".repeat(400)}` }
  const card = { kind: "approval", requestId: "r", tool: "WebFetch", input, view: viewOf("WebFetch", input) } as Approval
  expect(approvalBox(card, 0, 70, "", 12).map(plain).at(-1)).toContain("e see all, edit")
  expect(approvalBox(card, 0, 70, "", 40).map(plain).at(-1)).not.toContain("see all")
})

// An ACP search has no pattern: it read `Search ''`.
test("an ACP search with no pattern shows its title, not ''", () => {
  const input = { title: "Find todos" }
  const card = { kind: "approval", requestId: "r", tool: "Grep", input, view: viewOf("Grep", input) } as Approval
  expect(card.view?.target).toBe("Find todos")
  const text = approvalBox(card, 0, 70, "", 30).map(plain).join("\n")
  expect(text).not.toContain("''")
})

test("NotebookEdit shows the new cell source; ExitPlanMode its plan", () => {
  const notebook = box("NotebookEdit", { notebook_path: "/w/n.ipynb", new_source: "import os\nprint(os.getcwd())" }, "/w")
  expect(notebook.some((r) => r.includes("n.ipynb"))).toBe(true)
  expect(notebook.some((r) => r.includes("print(os.getcwd())"))).toBe(true)
  const plan = box("ExitPlanMode", { plan: "1. Read the code\n2. Fix the bug" })
  expect(plan.some((r) => r.includes("2. Fix the bug"))).toBe(true)
})

// Write rows were cut at the box's edge with no marker.
test("a Write row longer than the box wraps instead of being cut", () => {
  const long = `${"a".repeat(60)} SECRET_TAIL_${"b".repeat(20)}`
  const text = box("Write", { file_path: "x.txt", content: long }).join("\n")
  expect(text).toContain("SECRET_TAIL_")
  expect(text).toContain("b".repeat(20))
})

// Two diff lines that differ past the width looked the same.
test("a diff line wider than its row ends in …", () => {
  const rows = diffRows("a".repeat(50) + "1", "a".repeat(50) + "2", 1, 30).map((l) => plain(l))
  expect(rows.every((r) => r.endsWith("…"))).toBe(true)
  expect(diffRows("short", "short2", 1, 30).map((l) => plain(l).trimEnd().endsWith("…"))).toEqual([false, false])
})

// replace_all was shown as a single +1 −1 edit.
test("an Edit with replace_all says how many it replaces, and counts them all", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-cards-"))
  writeFileSync(join(dir, "a.py"), "x = 1\ny = x\nz = x\n")
  const rows = box("Edit", { file_path: join(dir, "a.py"), old_string: "x", new_string: "w", replace_all: true }, dir)
  expect(rows.some((r) => r.includes("+3 −3") && r.includes("replace all (3 occurrences)"))).toBe(true)
  expect(rows.some((r) => r.includes("Do you want to replace all 3 occurrences in a.py?"))).toBe(true)
  const done = outcome(
    { id: "e", name: "Edit", input: { file_path: "a.py", old_string: "x", new_string: "w", replace_all: true }, result: { output: "ok", isError: false }, ended: false },
    dir,
    80,
  )
  expect(plain(done.right)).toBe("+1 −1 · replace all")
})

const options = [{ label: "here", description: "" }]

test("a long answer typed into Other shows its end, with the cursor inside the box", () => {
  const q = new Questions("r", [{ question: "Where?", header: "Location", multi_select: false, options }])
  q.cursor = 1
  q.choose()
  const typed = "a".repeat(30) + "THE END"
  for (const c of typed) q.type(c)
  const box = questionBox(q, 30, 24)!
  const [column, row] = box.cursor!
  const line = plain(box.lines[row]!)
  expect(line).toStartWith("│ ❯ 2. …")
  expect(line).toContain("THE END")
  expect(width(line)).toBe(30)
  // The cursor is after the text and before the right border.
  expect(column).toBeLessThan(29)
  expect(width(line.slice(0, line.indexOf("THE END") + "THE END".length))).toBe(column)
})

test("an edit whose lines run past the box ends them in …, and the hint says e shows it all", () => {
  const long = "x".repeat(120)
  const card = { kind: "approval" as const, requestId: "a", tool: "Edit", input: { file_path: "a.txt", old_string: "short", new_string: long } }
  const rows = approvalBox(card, 0, 80, "", 24).map(plain)
  const added = rows.find((r) => r.includes("+  xxx"))!
  expect(added.trimEnd().replace(/│$/, "").trimEnd()).toEndWith("…")
  expect(rows.at(-1)).toContain("e see all, edit")
  // A short one has nothing hidden and no such hint.
  const short = { ...card, input: { file_path: "a.txt", old_string: "a", new_string: "b" } }
  expect(approvalBox(short, 0, 80, "", 24).map(plain).at(-1)).not.toContain("see all")
})

test("a long command capped to its first rows says e shows it all, unless its input was cut", () => {
  const command = Array.from({ length: 40 }, (_, i) => `echo ${i}`).join("\n")
  const card = { kind: "approval" as const, requestId: "a", tool: "Bash", input: { command } }
  expect(approvalBox(card, 0, 80, "", 24).map(plain).at(-1)).toContain("e see all, edit")
  expect(approvalBox({ ...card, cut: true }, 0, 80, "", 24).map(plain).at(-1)).not.toContain("see all")
})

const many = () =>
  new Questions("q1", [
    {
      question: "Which colour should the banner use?",
      header: "Colour",
      multi_select: false,
      options: Array.from({ length: 8 }, (_, i) => ({ label: `Colour ${i + 1}`, description: `a long description of colour ${i + 1}` })),
    },
  ])

// The box dropped rows from the top: the question itself went first.
test("a question too tall for the room keeps its question and cuts the options", () => {
  const q = many()
  q.cursor = 6
  const box = questionBox(q, 60, 12)!
  const rows = box.lines.map(plain)
  expect(rows.length).toBeLessThanOrEqual(12)
  expect(rows.some((r) => r.includes("Which colour should the banner use?"))).toBe(true)
  expect(rows.some((r) => r.includes("7. Colour 7"))).toBe(true)
  expect(rows.some((r) => r.includes("more"))).toBe(true)
})

// The cursor fix-up ignored the waiting card's two rows: it sat two rows low.
test("the typing cursor sits on the Other row, with another card waiting", () => {
  const q = many()
  q.cursor = 8
  q.choose()
  q.typing = "teal"
  for (const queue of [undefined, { tag: "1 of 2", next: [span("next: Bash command")] }]) {
    const box = questionBox(q, 60, 12, undefined, queue)!
    const rows = box.lines.map(plain)
    expect(rows.length).toBeLessThanOrEqual(12)
    expect(rows.some((r) => r.includes("Which colour should the banner use?"))).toBe(true)
    const [x, y] = box.cursor!
    expect(rows[y]).toContain("9. teal")
    expect(rows[y]!.slice(0, x).endsWith("teal")).toBe(true)
  }
})
