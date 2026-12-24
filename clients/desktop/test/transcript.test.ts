// The chat as data: the state half of the TUI's transcript and fold tests,
// and what the page needs besides: stable keys, and who is told of a change.

import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Event } from "../src/protocol"
import { batchLine } from "../src/view/tools"
import { type Item, Transcript } from "../src/view/transcript"

const call = (id: string, name: string, input: unknown = {}): Event => ({ kind: "tool_call", id, name, input })
const bash = (id: string, command: string) => call(id, "Bash", { command })
const result = (id: string, output: string, is_error = false): Event => ({ kind: "tool_result", id, output, is_error })
const output = (text: string, id = "1"): Event => ({ kind: "tool_output", id, text })
const text = (text: string): Event => ({ kind: "text", text })
const user = (text: string): Event => ({ kind: "user", text })
const notice = (text: string): Event => ({ kind: "notice", text, level: "info" })
const ended: Event = { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 0, context_used: 0, context_window: 0 }

function played(events: Event[], now?: number): Transcript {
  const t = new Transcript()
  for (const event of events) t.apply(event, now)
  return t
}

/** An item in a word: `user hi`, `thinking 4s`, `Bash ok`. */
function word(item: Item): string {
  switch (item.kind) {
    case "tool":
      return `${item.tool.name} ${item.tool.result ? (item.tool.result.isError ? "failed" : "ok") : item.tool.ended ? "interrupted" : "runs"}`
    case "thinking":
      return `thinking${item.ms === undefined ? "" : ` ${item.ms}`}`
    default:
      return `${item.kind} ${item.text}`
  }
}
const drawn = (t: Transcript) => t.blocks().map((b) => (b.folded ? `[${b.items.length}]` : b.items.map(word).join(", ")))
const keys = (t: Transcript) => t.blocks().map((b) => b.key)
const live = (chunks: string[], delta = true) => {
  const t = new Transcript(() => delta)
  t.apply(bash("1", "build"), 1000)
  for (const chunk of chunks) t.apply(output(chunk), 1200)
  return t.tool("1")!
}

describe("transcript", () => {
  test("streamed text is replaced by the finished block, in the same item", () => {
    const t = played([user("hi"), { kind: "thinking_delta", text: "" }])
    expect(drawn(t)).toEqual(["user hi"])
    t.apply({ kind: "text_delta", text: "Hel" })
    const item = t.items[2]!
    t.apply({ kind: "text_delta", text: "lo" })
    expect(drawn(t)).toEqual(["user hi", "thinking", "assistant Hello"])
    t.apply(text("Hello **you**"))
    expect(drawn(t)).toEqual(["user hi", "thinking", "assistant Hello **you**"])
    expect(t.items[2]).toBe(item)
    expect(item).toMatchObject({ kind: "assistant", done: true })
  })

  test("a final text without deltas, and deltas without a final text, both show in full", () => {
    expect(drawn(played([user("q"), text("whole"), ended]))).toEqual(["user q", "assistant whole"])
    const cut = played([{ kind: "text_delta", text: "one\n" }, { kind: "text_delta", text: "two" }, ended])
    expect(drawn(cut)).toEqual(["assistant one\ntwo"])
    expect(cut.items[0]).toMatchObject({ done: true })
  })

  test("an empty delta makes no empty row", () => {
    expect(drawn(played([{ kind: "text_delta", text: "" }]))).toEqual([])
  })

  test("a notice while an answer streams does not cut it in two, the server's or the window's", () => {
    const t = played([{ kind: "text_delta", text: "Hel" }, notice("meanwhile")])
    t.notice("could not reach it")
    t.apply({ kind: "text_delta", text: "lo" })
    t.apply(text("Hello"))
    expect(drawn(t)).toEqual(["assistant Hello", "notice meanwhile", "notice could not reach it"])
    expect(t.lastServer()).toBe(t.items[1])
    const thought = played([{ kind: "thinking_delta", text: "a" }, notice("n"), { kind: "thinking", id: "t", text: "all" }])
    expect(drawn(thought)).toEqual(["thinking", "notice n"])
  })

  test("a thought is timed by the server, else by when it came; a stored one has no time", () => {
    const t = new Transcript()
    t.apply({ kind: "thinking_delta", text: "First." }, 1000)
    expect(drawn(t)).toEqual([])
    t.apply({ kind: "thinking", id: "a", text: "First.", duration_ms: 4200 }, 5200)
    t.apply({ kind: "thinking_delta", text: "Second." }, 6000)
    t.apply({ kind: "thinking", id: "b", text: "" }, 6500)
    // No event ends this one: the answer does.
    t.apply({ kind: "thinking_delta", text: "Third." }, 7000)
    t.apply({ kind: "text_delta", text: "ok" }, 7300)
    t.apply(text("ok"), 7400)
    t.apply({ kind: "thinking", id: "x", text: "hmm" })
    expect(drawn(t)).toEqual(["thinking 4200", "thinking 500", "thinking 300", "assistant ok", "thinking"])
    expect(t.items[1]).toMatchObject({ text: "Second.", id: "b" })
  })

  test("a message goes without the context its chips brought; their sources stay as tags", () => {
    const sent = '<context source="git">\ndiff\n</context>\n\nlook at this'
    expect(played([{ kind: "user", text: sent, context: ["git"] }]).items[0]).toMatchObject({ text: "look at this", context: ["git"] })
    // Typed by the user, it stays.
    expect(played([user(sent)]).items[0]).toMatchObject({ text: sent })
  })

  test("a result finds its tool by id; one of no tool changes nothing", () => {
    const t = new Transcript()
    t.apply(bash("1", "a"), 1000)
    t.apply(bash("2", "b"), 1100)
    t.apply(result("2", "two"), 1500)
    t.apply(result("9", "none"), 1500)
    t.apply(output("none", "9"))
    expect(drawn(t)).toEqual(["Bash runs, Bash ok"])
    expect(t.tool("2")).toMatchObject({ started: 1100, finished: 1500, result: { output: "two", isError: false } })
    t.apply(result("1", "no", true), 1600)
    expect(drawn(t)).toEqual(["Bash failed, Bash ok"])
  })

  test("a turn that ends closes its tools, and claude's end is said", () => {
    const t = played([bash("0", "ls"), result("0", "x"), bash("1", "sleep 9"), ended])
    expect(drawn(t)).toEqual(["Bash ok, Bash interrupted"])
    t.apply({ kind: "ended", reason: "claude exited" })
    t.apply({ kind: "ended", reason: "could not start claude" })
    expect(t.items.slice(2)).toMatchObject([
      { text: "claude exited", level: "info" },
      { text: "could not start claude", level: "error" },
    ])
  })

  test("what the approval asked takes the place of the tool's first draft: only its keys, and not when cut", () => {
    const t = played([call("p", "Patch", { changes: "draft" })])
    const ask = (input: unknown, more = {}): Event => ({ kind: "approval_needed", request_id: "r", tool: "Patch", input, tool_use_id: "p", ...more })
    t.apply(ask({ changes: "cut", reason: "why" }, { cut: true }))
    expect(t.tool("p")).toMatchObject({ input: { changes: "draft" }, draft: true })
    const view = { kind: "edit", verb: "Edit", target: "b", summary: "Edit b" } as const
    t.apply(ask({ changes: "asked", reason: "why" }, { view }))
    expect(t.tool("p")).toMatchObject({ input: { changes: "asked" }, view })
    expect(t.tool("p")!.draft).toBeUndefined()
    // A subagent's ask, or another tool's, is not about it.
    t.apply(ask({ changes: "other" }, { agent_id: "a" }))
    t.apply({ kind: "approval_needed", request_id: "r", tool: "Edit", input: { changes: "other" }, tool_use_id: "p" })
    expect(t.tool("p")!.input).toEqual({ changes: "asked" })
  })

  test("events that are not of the chat, or not known, change and tell nothing", () => {
    const t = played([user("hi")])
    let told = 0
    t.watch.on(() => told++)
    const before = t.blocks()
    t.apply({ kind: "usage", output_tokens: 3 })
    t.apply({ kind: "approval_resolved", request_id: "r" })
    t.apply({ kind: "teleported", to: "mars" } as unknown as Event)
    expect(t.blocks()).toBe(before)
    expect(told).toBe(0)
  })
})

describe("a running tool's output", () => {
  test("split mid-line across deltas it stays one line, and none are counted as dropped", () => {
    const t = new Transcript()
    t.apply(bash("1", "cargo test"), 1000)
    for (const chunk of ["Compi", "ling a\nCompiling", " b\n", "Running", " tests"]) t.apply(output(chunk), 1200)
    const tool = t.tool("1")!
    expect(tool.live).toEqual(["Compiling a", "Compiling b", "Running tests"])
    expect(tool.liveCut).toBeUndefined()
    for (let i = 0; i < 25; i++) t.apply(output(i % 2 ? `${i}\n` : `part ${i} `), 1200)
    expect(tool.live).toHaveLength(15)
    expect(tool.live?.[2]).toBe("Running testspart 0 1")
    expect(tool.liveCut).toBeUndefined()
  })

  test("only the last 20 lines are kept, and how many went", () => {
    const tool = live([Array.from({ length: 50 }, (_, i) => `${i}\n`).join(""), "50\n"])
    expect([tool.live!.length, tool.live![0], tool.liveCut]).toEqual([20, "31", 31])
  })

  test("a line is ended at 64K, at the same places however its parts came", () => {
    const long = "x".repeat(64 * 1024)
    expect(live([long, "\n", "next\n"]).live).toEqual([long, "next"])
    expect(live([long, "tail\n"]).live).toEqual([long, "tail"])
    const whole = `${long}xxxx`
    const one = live([whole]).live
    expect(one).toEqual([long, "xxxx"])
    expect(live([whole.slice(0, 10), whole.slice(10)]).live).toEqual(one)
    expect(live([`${whole}\nnext`]).live).toEqual([...one!, "next"])
    // A character of two UTF-16 units at the break stays whole, on the next line.
    const emoji = `${"y".repeat(64 * 1024 - 1)}😀z`
    const broken = live([emoji]).live
    expect(broken).toEqual(["y".repeat(64 * 1024 - 1), "😀z"])
    expect(live([emoji.slice(0, 64 * 1024 - 1), emoji.slice(64 * 1024 - 1)]).live).toEqual(broken)
  })

  test("from a server without output.delta, each event is whole lines", () => {
    expect(live(["working", "working 50%", "a\nb\n"], false).live).toEqual(["working", "working 50%", "a", "b"])
    expect(live(["working", " 50%"]).live).toEqual(["working 50%"])
  })

  test("a lone \\r redraws the open line instead of adding to it", () => {
    expect(live(["working 10%", "\rworking 50%", "\rworking 90%"]).live).toEqual(["working 90%"])
    // A return at the end waits for the text that takes the line's place.
    expect(live(["10%\r", "50%\r", "90%"]).live).toEqual(["90%"])
    expect(live(["10%\r", "\n", "done\n"]).live).toEqual(["10%", "done"])
    expect(live(["a\r\nb\n"]).live).toEqual(["a", "b"])
    expect(live(["start\n10%\r20%\r30%\ndone"]).live).toEqual(["start", "30%", "done"])
  })

  test("the server's note that it cut the output is a line of its own", () => {
    const start = "z".repeat(256)
    expect(live([`${start}\n[10 more bytes cut]`, "more"]).live).toEqual([start, "[10 more bytes cut]", "more"])
  })
})

/** Read, edit, run: a batch of three, timed from 1 s to 5.2 s. */
function three(t: Transcript, run = true) {
  t.apply(call("r", "Read"), 1000)
  t.apply(result("r", "1\n2\n"), 1300)
  t.apply(call("e", "Edit"), 1400)
  t.apply(result("e", "ok"), 1600)
  t.apply(bash("b", "pytest"), 1700)
  if (run) t.apply(result("b", "== 14 passed in 0.4s =="), 5200)
}

describe("batches", () => {
  test("two tools stay two lines, whatever follows", () => {
    expect(drawn(played([call("r", "Read"), result("r", "1"), call("g", "Grep"), result("g", "a"), text("next")]))).toEqual(["Read ok, Grep ok", "assistant next"])
  })

  test("three or more fold into one line once the model moves on, also to a thought that has no row yet", () => {
    const t = new Transcript()
    three(t)
    const open = t.blocks()[0]!
    expect(open).toMatchObject({ key: "batch:tool:r", folded: false })
    t.apply({ kind: "thinking_delta", text: "so" }, 5300)
    const [folded] = t.blocks()
    expect(t.blocks()).toHaveLength(1)
    expect(folded).toMatchObject({ key: "batch:tool:r", folded: true })
    expect(folded).not.toBe(open)
    const tools = folded!.items.flatMap((i) => (i.kind === "tool" ? [i.tool] : []))
    expect(batchLine(tools)).toEqual({ count: 3, words: "1 Read · 1 Edit · 1 Bash", right: [{ text: "14 passed", tone: "ok" }], time: "4.2s" })
  })

  test("a running tool keeps its batch open; it folds when the tool is done", () => {
    const t = new Transcript()
    three(t, false)
    t.apply(notice("meanwhile"))
    expect(drawn(t)).toEqual(["Read ok, Edit ok, Bash runs", "notice meanwhile"])
    t.apply(result("b", "done"))
    expect(drawn(t)).toEqual(["[3]", "notice meanwhile"])
  })

  test("a result that comes after its batch folded makes another block of it: its line says something else", () => {
    const t = new Transcript()
    three(t, false)
    t.apply(ended)
    t.apply(text("so"))
    const before = t.blocks()[0]!
    expect(before.folded).toBe(true)
    t.apply(result("b", "late"))
    expect(t.blocks()[0]).not.toBe(before)
  })
})

describe("keys", () => {
  test("a thought cut short takes no number: the ones after it have the keys of a replay, which lacks it", () => {
    const think = (id: string): Event[] => [{ kind: "thinking_delta", text: id }, { kind: "thinking", id, text: id }]
    const live = played([user("a"), { kind: "thinking_delta", text: "cut" }, ended, user("b"), ...think("second"), text("x"), ...think("third")])
    const replay = played([user("a"), ended, user("b"), { kind: "thinking", id: "second", text: "" }, text("x"), { kind: "thinking", id: "third", text: "" }])
    expect(keys(live)).toEqual(["user:1", "cut:1", "user:2", "thinking:1", "assistant:1", "thinking:2"])
    expect(keys(replay)).toEqual(keys(live).filter((key) => key !== "cut:1"))
  })

  test("a thought that already had its row when the whole of it came is drawn by its new key", () => {
    const t = played([{ kind: "thinking_delta", text: "a" }, { kind: "text_delta", text: "" }])
    expect(keys(t)).toEqual(["cut:1"])
    let told = 0
    t.watch.on(() => told++)
    t.apply({ kind: "thinking", id: "t", text: "all" })
    expect([keys(t), told]).toEqual([["thinking:1"], 1])
  })

  test("each kind counts its own; a call id that comes twice gets ~2, and never another's key", () => {
    const t = played([user("a"), call("x~2", "Read"), text("b"), call("x", "Read"), text("c"), call("x", "Read"), notice("n"), { kind: "thinking", id: "t", text: "" }, user("d")])
    expect(t.items.map((i) => i.key)).toEqual(["user:1", "tool:x~2", "assistant:1", "tool:x", "assistant:2", "tool:x~3", "notice:1", "thinking:1", "user:2"])
    t.apply(result("x", "last"))
    expect(t.items.map(word).filter((w) => w === "Read ok")).toHaveLength(1)
    expect((t.items[5] as { tool: { result?: unknown } }).tool.result).toBeDefined()
  })

  test("a replay from the log, without its deltas, gives the same blocks the same keys", () => {
    const deltas: Event[] = [user("go"), { kind: "thinking_delta", text: "hm" }, { kind: "thinking", id: "t", text: "hm" }, { kind: "text_delta", text: "Lo" }, text("Look"), bash("1", "a"), output("x\n"), result("1", "x"), bash("2", "b"), result("2", ""), bash("3", "c"), result("3", ""), { kind: "text_delta", text: "part" }, ended, user("again")]
    const live = played(deltas, 1000)
    // The server joins an answer cut short into one text (`settle_deltas`).
    const log = deltas.flatMap((e): Event[] => (e.kind === "text_delta" ? (e.text === "part" ? [text("part")] : []) : e.kind === "thinking_delta" || e.kind === "tool_output" ? [] : [e]))
    expect(keys(played(log))).toEqual(keys(live))
    expect(drawn(played(log)).map((d) => d.replace(/ \d+$/, ""))).toEqual(drawn(live).map((d) => d.replace(/ \d+$/, "")))
  })
})

describe("a reply that is cut off and starts again after a thought", () => {
  const delta = (text: string): Event => ({ kind: "text_delta", text })
  const again: Event[] = [delta("The bug is in par"), { kind: "thinking", id: "t", text: "Start over." }, delta("The bug"), delta(" is in lexer")]
  const log: Event[] = [user("go"), { kind: "thinking", id: "t", text: "Start over." }, text("The bug is in lexer.rs."), user("next"), text("Yes")]

  test("the new answer is one of its own under the thought, and all is as in a replay, keys too", () => {
    for (const streamed of [false, true]) {
      const thought: Event[] = streamed ? [{ kind: "thinking_delta", text: "Start" }] : []
      const live = played([user("go"), again[0]!, ...thought])
      if (streamed) expect(live.items.map(word)).toEqual(["user go", "assistant The bug is in par", "thinking"])
      for (const event of again.slice(1)) live.apply(event)
      expect(drawn(live)).toEqual(["user go", "thinking", "assistant The bug is in lexer"])
      expect(live.lastServer()).toMatchObject({ kind: "assistant", done: false })
      for (const event of log.slice(2)) live.apply(event)
      expect(drawn(live)).toEqual(drawn(played(log)))
      expect(live.items.map((i) => i.key)).toEqual(played(log).items.map((i) => i.key))
    }
  })

  test("a thought that never comes whole leaves the first words, as the server's log does; a notice in between changes nothing", () => {
    const t = played([delta("one"), notice("n"), { kind: "thinking_delta", text: "hm" }, ended])
    expect(drawn(t)).toEqual(["assistant one", "notice n", "thinking"])
    const whole = played([delta("one"), notice("n"), { kind: "thinking_delta", text: "hm" }, { kind: "thinking", id: "t", text: "hm" }, text("two")])
    expect(drawn(whole)).toEqual(["notice n", "thinking", "assistant two"])
    expect(whole.items.at(-1)!.key).toBe("assistant:1")
  })
})

describe("the window's own items", () => {
  test("they go back after as many of the server's as they followed, as the same items", () => {
    const events = [user("a"), bash("1", "x"), result("1", ""), text("b")]
    const old = new Transcript()
    old.notice("first")
    for (const event of events) old.apply(event)
    old.notice("last")
    const own = old.ownItems()
    expect(own.map((o) => o.after)).toEqual([0, 3])
    const again = played([...events, user("new")])
    again.notice("before")
    let told = 0
    again.watch.on(() => told++)
    again.putOwn(own)
    expect(drawn(again)).toEqual(["notice first", "user a", "Bash ok", "assistant b", "notice last", "user new", "notice before"])
    expect(told).toBe(1)
    expect(again.items[0]).toBe(old.items[0]!)
    expect(new Set(again.items.map((i) => i.key)).size).toBe(again.items.length)
    // And once more, from the second.
    const third = played(events)
    third.putOwn(again.ownItems().slice(0, 2))
    expect(drawn(third)).toEqual(drawn(old))
    expect(third.lastServer()).toMatchObject({ key: "assistant:1" })
  })

  test("a thought cut off short, which a replay lacks, moves none of them", () => {
    const old = played([user("a"), { kind: "thinking_delta", text: "hm" }, ended])
    old.notice("interrupted")
    old.apply(user("b"))
    const again = played([user("a"), ended, user("b")])
    again.putOwn(old.ownItems())
    expect(drawn(again)).toEqual(["user a", "notice interrupted", "user b"])
  })

  test("one between tools keeps them apart, put back too, and the tools go on", () => {
    const t = played([bash("1", "a"), bash("2", "b"), bash("3", "c")])
    t.putOwn([{ after: 3, item: (() => { const o = new Transcript(); o.notice("n"); return o.items[0]! })() }])
    for (const id of ["1", "2", "3"]) t.apply(result(id, ""))
    expect(drawn(t)).toEqual(["[3]", "notice n"])
    t.apply(bash("4", "d"))
    expect(drawn(t)).toEqual(["[3]", "notice n", "Bash runs"])
  })
})

describe("who is told", () => {
  test("a word that streams in tells its own item only; other blocks stay the same objects", () => {
    const t = played([user("a"), { kind: "text_delta", text: "b" }])
    const told: string[] = []
    t.watch.on(() => told.push("list"))
    for (const item of t.items) item.watch.on(() => told.push(item.key))
    const before = t.blocks()
    t.apply({ kind: "text_delta", text: "c" })
    expect(told).toEqual(["assistant:1"])
    expect(t.blocks()).toBe(before)
    t.apply(user("d"))
    expect(told).toEqual(["assistant:1", "assistant:1", "list"])
    expect(t.blocks()).not.toBe(before)
    expect(t.blocks()[0]).toBe(before[0]!)
  })

  // Every list told or not told is checked against one made from nothing.
  test("over random events, the list is told exactly when it changes, and is as one built anew", () => {
    let seed = 7
    const random = (n: number) => (seed = (seed * 1103515245 + 12345) % 2147483648) % n
    for (let round = 0; round < 60; round++) {
      const t = new Transcript()
      let shown = t.blocks()
      let told = false
      t.watch.on(() => (told = true))
      for (let step = 0; step < 60; step++) {
        const id = String(random(12))
        const events: Event[] = [bash(id, "x"), bash(id, "y"), call(id, "Read"), result(id, "ok"), result(id, "no", true), output("x\n", id), { kind: "text_delta", text: "w" }, { kind: "thinking_delta", text: "t" }, { kind: "thinking", id, text: "t" }, text("w"), user("u"), notice("n"), ended]
        told = false
        const pick = random(events.length + 1)
        if (pick === events.length) t.notice("own")
        else t.apply(events[pick]!)
        const now = t.blocks()
        expect(now === shown).toBe(!told)
        shown = now
        const fresh = new Transcript()
        fresh.putOwn(t.items.map((item) => ({ after: 0, item })))
        expect(fresh.blocks()).toEqual([...now])
      }
    }
  })
})

test("the golden scenes play whole: every tool has its result, and no key comes twice", () => {
  const golden = join(import.meta.dir, "../../../qa/golden/v1")
  for (const scene of ["transcript/tool-kinds", "transcript/text", "approvals/allowed", "approvals/denied", "agents/subagents"]) {
    const t = new Transcript()
    let calls = 0
    for (const line of readFileSync(join(golden, `${scene}.jsonl`), "utf8").split("\n").filter(Boolean)) {
      const message = JSON.parse(line) as { type: string; event: Event }
      if (message.type !== "event") continue
      if (message.event.kind === "tool_call") calls++
      t.apply(message.event, 1000)
    }
    const tools = t.items.flatMap((i) => (i.kind === "tool" ? [i.tool] : []))
    expect([scene, tools.length, tools.filter((x) => !x.result).length]).toEqual([scene, calls, 0])
    expect(new Set(t.items.map((i) => i.key)).size).toBe(t.items.length)
    expect(t.items.length).toBeGreaterThan(1)
  }
})

describe("long threads", () => {
  /** 20,000 events: turns of a thought, tools with output, and an answer in words. */
  function long(): Event[] {
    const events: Event[] = []
    for (let n = 0; events.length < 20_000; n++) {
      events.push(user(`turn ${n}`), { kind: "thinking_delta", text: "hm" }, { kind: "thinking", id: `t${n}`, text: "hm" })
      for (let k = 0; k < 4; k++) events.push(bash(`${n}-${k}`, "make"), output("a line\n", `${n}-${k}`), result(`${n}-${k}`, "done\n".repeat(50)))
      for (let k = 0; k < 10; k++) events.push({ kind: "text_delta", text: "word " })
      events.push(text("word ".repeat(10)), ended)
    }
    return events
  }

  const timed = (what: string, run: () => void) => {
    const start = performance.now()
    run()
    const ms = performance.now() - start
    if (process.env.H7_TIMES) console.log(`${what}: ${ms.toFixed(1)} ms`)
    return ms
  }

  test("20,000 events are fast, stored, live with the list read after each change, and all tools in one batch", () => {
    const events = long()
    // Far above what they take (tens of ms), far below what a look through the whole chat for each event would.
    expect(timed("stored", () => void played(events).blocks())).toBeLessThan(1000)
    const t = new Transcript()
    t.watch.on(() => void t.blocks())
    expect(timed("live", () => events.forEach((e) => t.apply(e, 1000)))).toBeLessThan(3000)
    const batch = Array.from({ length: 10_000 }, (_, i) => [call(`${i}`, "Read"), result(`${i}`, "x")]).flat()
    expect(timed("one batch", () => void played(batch).blocks())).toBeLessThan(1000)
    const words = Array.from({ length: 20_000 }, (): Event => output("0123456789"))
    expect(timed("one line of output", () => void played([bash("1", "x"), ...words]))).toBeLessThan(2000)
  })
})
