import { expect, it } from "vitest"

import type { Event } from "../../src/protocol"
import { approvalOptions, inputJson, inputParts, pendingAsks, questionAnswers, visible } from "../../src/controls/asks"

const ask = (id: string, extra: object = {}): Event => ({ kind: "approval_needed", request_id: id, tool: "Bash", input: { command: "ls" }, ...extra })

it("keeps the asks nothing resolved, cancelled or answered here", () => {
  const events: Event[] = [
    ask("a"),
    ask("b"),
    { kind: "question", request_id: "q", questions: [] },
    { kind: "approval_resolved", request_id: "a" },
    ask("c"),
    { kind: "approval_cancelled", request_id: "c" },
    ask("d"),
  ]
  expect(pendingAsks(events).map((a) => a.request_id)).toEqual(["b", "q", "d"])
  expect(pendingAsks(events, new Set(["q"])).map((a) => a.request_id)).toEqual(["b", "d"])
})

it("offers allow, always for each scope the server keeps, and deny", () => {
  const plain = approvalOptions(ask("a") as Extract<Event, { kind: "approval_needed" }>)
  expect(plain.map((o) => o.answer)).toEqual(["allow", "deny"])
  const session = approvalOptions(ask("a", { always: "cargo test" }) as Extract<Event, { kind: "approval_needed" }>)
  expect(session.map((o) => [o.answer, o.scope])).toEqual([["allow", undefined], ["always", "session"], ["deny", undefined]])
  const all = approvalOptions(ask("a", { always: "cargo test", always_scopes: ["global", "folder", "session"] }) as Extract<Event, { kind: "approval_needed" }>)
  expect(all.map((o) => o.scope ?? o.answer)).toEqual(["allow", "session", "folder", "global", "deny"])
  expect(all[2]!.label).toBe("Always allow cargo test in this folder")
})

it("lays out every field of the input, whole", () => {
  const long = "x".repeat(100_000)
  const input = { command: `echo ${long}\nrm -rf build`, timeout: 5, nested: { a: [1, 2, { b: "c" }] }, empty: "" }
  const parts = inputParts(input)
  expect(parts.map((p) => p.key)).toEqual(["command", "timeout", "nested", "empty"])
  expect(parts[0]).toEqual({ key: "command", text: input.command, raw: true })
  expect(parts[1]!.text).toBe("5")
  expect(JSON.parse(parts[2]!.text)).toEqual(input.nested)
  expect(parts[3]).toEqual({ key: "empty", text: "", raw: true })
  // Not an object: its JSON, as one part.
  expect(inputParts(["a", "b"])).toEqual([{ key: "", text: inputJson(["a", "b"]), raw: false }])
  expect(inputParts(undefined)).toEqual([{ key: "", text: "null", raw: false }])
  expect(inputJson(input)).toBe(JSON.stringify(input, null, 2))
})

it("shows invisible characters by their code", () => {
  const text = "ls\u202e txt.exe\u200b\u0007\tend\n"
  const segs = visible(text)
  expect(segs).toEqual([
    { text: "ls" },
    { text: "\\u202E", code: true },
    { text: " txt.exe" },
    { text: "\\u200B", code: true },
    { text: "\\u0007", code: true },
    { text: "\tend\n" },
  ])
  // Nothing of the rest is lost.
  expect(segs.filter((s) => !s.code).map((s) => s.text).join("")).toBe("ls txt.exe\tend\n")
})

it("answers each question with its chosen labels, then what was typed", () => {
  const questions = [
    { question: "Which?", header: "Pick", multi_select: false, options: [{ label: "A", description: "" }, { label: "B", description: "" }] },
    { question: "Which ones?", header: "Many", multi_select: true, options: [{ label: "X", description: "" }, { label: "Y", description: "" }] },
    { question: "Unanswered", header: "", multi_select: false, options: [] },
  ]
  expect(questionAnswers(questions, [[1], [1, 0], []], ["", " and Z ", ""])).toEqual({ "Which?": "B", "Which ones?": "X, Y, and Z" })
})
