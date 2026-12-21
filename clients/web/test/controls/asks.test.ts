import { expect, it } from "vitest"

import type { Event } from "../../src/protocol"
import { approvalOptions, busyNow, inputJson, inputParts, pendingAsks, questionAnswers, visible } from "../../src/controls/asks"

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

const turnEnded: Event = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 0, context_used: 0, context_window: 0 }

it("drops the main agent's asks when its turn ends, keeps a subagent's", () => {
  const events: Event[] = [
    ask("main"),
    { kind: "question", request_id: "mq", questions: [] },
    ask("sub", { agent_id: "agent-1" }),
    { kind: "question", request_id: "sq", questions: [], agent_id: "agent-1" },
    turnEnded,
    ask("next"),
  ]
  expect(pendingAsks(events).map((a) => a.request_id)).toEqual(["sub", "sq", "next"])
  // The subagent's ask still resolves as usual after the turn.
  expect(pendingAsks([...events, { kind: "approval_resolved", request_id: "sub" }]).map((a) => a.request_id)).toEqual(["sq", "next"])
})

it("drops every ask when the session ends", () => {
  const events: Event[] = [ask("main"), ask("sub", { agent_id: "agent-1" }), { kind: "ended", reason: "exit" }]
  expect(pendingAsks(events)).toEqual([])
  expect(pendingAsks([...events, ask("after")]).map((a) => a.request_id)).toEqual(["after"])
})

it("offers allow, always for each scope the server keeps, and deny", () => {
  const plain = approvalOptions(ask("a") as Extract<Event, { kind: "approval_needed" }>)
  expect(plain.map((o) => o.answer)).toEqual(["allow", "deny"])
  const session = approvalOptions(ask("a", { always: "cargo test" }) as Extract<Event, { kind: "approval_needed" }>)
  expect(session.map((o) => [o.answer, o.scope])).toEqual([["allow", undefined], ["always", "session"], ["deny", undefined]])
  const all = approvalOptions(ask("a", { always: "cargo test", always_scopes: ["global", "folder", "session"] }) as Extract<Event, { kind: "approval_needed" }>)
  expect(all.map((o) => o.scope ?? o.answer)).toEqual(["allow", "session", "folder", "global", "deny"])
  expect(all[2]!.label).toBe("Always allow cargo test in this folder")
  expect(all[2]!).toMatchObject({ rule: "cargo test", where: "in this folder" })
  const hidden = approvalOptions(ask("a", { always: "a\u202eb" }) as Extract<Event, { kind: "approval_needed" }>)
  expect(hidden[1]!.label).toBe("Always allow a\\u202Eb for this chat")
  expect(hidden[1]!.rule).toBe("a\u202eb")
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

it("shows every control, format and default-ignorable character by its code", () => {
  const hidden = [
    0x0d, // carriage return: can redraw a line over itself
    0x00, 0x1b, 0x7f, 0x85, // other controls
    0x034f, 0x115f, 0x1160, 0x17b4, 0x17b5, 0x3164, 0xffa0, // ignorables that draw as nothing
    0xfe0f, 0xe0100, // variation selectors
    0xe0001, 0xe0041, 0xe007f, // tag characters
    0x00ad, 0x061c, 0x180e, 0x200b, 0x200d, 0x2060, 0x2066, 0x202e, 0xfeff, 0xfff9, // format characters
  ]
  for (const cp of hidden) {
    const ch = String.fromCodePoint(cp)
    const segs = visible(`a${ch}b`)
    const hex = cp.toString(16).toUpperCase()
    expect(segs, `U+${hex}`).toEqual([{ text: "a" }, { text: hex.length > 4 ? `\\u{${hex}}` : `\\u${hex.padStart(4, "0")}`, code: true }, { text: "b" }])
  }
  // Tab, newline and ordinary text, accents and emoji stay as they are.
  for (const text of ["a\tb\nc", "café", "日本語", "x \u00e9 y", "\u{1F600}"]) expect(visible(text)).toEqual([{ text }])
})

it("reads whether a turn runs from the last status event", () => {
  const status = (busy: boolean) => ({ kind: "status", mode: "default", busy }) as const
  expect(busyNow([], true)).toBe(true)
  expect(busyNow([], false)).toBe(false)
  expect(busyNow([status(true), { kind: "text", text: "x" }], false)).toBe(true)
  expect(busyNow([status(true), status(false)], true)).toBe(false)
})

it("answers each question with its chosen labels, then what was typed", () => {
  const questions = [
    { question: "Which?", header: "Pick", multi_select: false, options: [{ label: "A", description: "" }, { label: "B", description: "" }] },
    { question: "Which ones?", header: "Many", multi_select: true, options: [{ label: "X", description: "" }, { label: "Y", description: "" }] },
    { question: "Unanswered", header: "", multi_select: false, options: [] },
  ]
  expect(questionAnswers(questions, [[1], [1, 0], []], ["", " and Z ", ""])).toEqual({ "Which?": "B", "Which ones?": "X, Y, and Z" })
})
