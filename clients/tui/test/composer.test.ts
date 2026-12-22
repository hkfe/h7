import { describe, expect, test } from "bun:test"

import { Burst, GAP_MS, type Input, WINDOW_MS } from "../src/input/burst"
import { Composer, draftText } from "../src/input/composer"
import { char, ctrl, key } from "../src/input/key"

/** What Burst handed on, without when each came: for tests about what it is. */
const untimed = (inputs: Input[]) => inputs.map(({ at: _at, ...input }) => input)

describe("composer", () => {
  test("edits at the cursor across lines", () => {
    const c = new Composer()
    c.insert("héllo")
    c.left()
    c.backspace()
    expect(c.text()).toBe("hélo")
    c.insert("\r\nworld")
    expect(c.text()).toBe("hél\nworldo")
    c.up()
    c.home()
    c.delete()
    expect(c.text()).toBe("él\nworldo")
    c.down()
    c.end()
    c.insert("!")
    expect(c.text()).toBe("él\nworldo!")
  })

  // Backspace left half an emoji, and each part of one counted as its own width.
  test("keys and rows go by whole characters: emoji with modifiers, flags, accents", () => {
    const c = new Composer()
    c.insert("a👍🏽")
    c.backspace()
    expect(c.text()).toBe("a")
    c.insert("👨‍👩‍👧b")
    c.left()
    c.left()
    expect(c.text().slice(0, 1)).toBe("a")
    c.delete()
    expect(c.text()).toBe("ab")
    c.end()
    c.insert("🇮🇪e\u0301")
    c.backspace()
    c.backspace()
    expect(c.text()).toBe("ab")
    const d = new Composer()
    d.insert("👍🏽👍🏽")
    expect(d.layout(5).rows).toEqual(["👍🏽👍🏽"])
  })

  test("up on an empty composer recalls sent messages", () => {
    const c = new Composer()
    c.insert("first")
    expect(c.take()).toBe("first")
    c.insert("second")
    c.take()
    c.up()
    expect(c.text()).toBe("second")
    c.up()
    expect(c.text()).toBe("first")
    c.down()
    expect(c.text()).toBe("second")
    c.down()
    expect(c.text()).toBe("")
  })

  // Pasted text that shows another chip's label is text: only the chip's own placeholder stands for it.
  test("a label inside pasted text is not the chip's placeholder", () => {
    const c = new Composer()
    const first = `${Array.from({ length: 12 }, (_, i) => `a${i}`).join("\n")}\nsee [Pasted 11 lines]`
    const second = Array.from({ length: 11 }, (_, i) => `b${i}`).join("\n")
    c.paste(first)
    c.insert(" ")
    c.paste(second)
    expect(c.text()).toBe("[Pasted 13 lines] [Pasted 11 lines]")
    expect(draftText(c.save())).toBe(`${first} ${second}`)
    expect(c.message().text).toBe(`${first} ${second}`)
  })

  test("a large paste is one placeholder sent as the text", () => {
    const c = new Composer()
    const big = Array.from({ length: 12 }, (_, i) => `line ${i + 1}\r\n`).join("")
    c.insert("see ")
    c.paste(big)
    c.paste(big)
    expect(c.text()).toBe("see [Pasted 12 lines][Pasted 12 lines #2]")
    c.backspace()
    expect(c.text()).toBe("see [Pasted 12 lines]")
    c.insert(" ok")
    const sent = c.take()
    expect(sent.startsWith("see line 1\nline 2\n")).toBe(true)
    expect(sent.endsWith("line 12\n ok")).toBe(true)
    c.paste("short\r\npaste")
    expect(c.text()).toBe("short\npaste")
    c.clear()
    c.paste("x".repeat(1500))
    expect(c.text()).toBe("[Pasted 1500 chars]")
    c.home()
    c.delete()
    expect(c.text()).toBe("")
  })

  // The cursor could sit inside `[Pasted 12 lines]`: a key typed there
  // broke the label, and the paste was dropped without a word.
  test("the cursor steps over a chip, and an edit at it takes it whole", () => {
    const c = new Composer()
    const big = Array.from({ length: 12 }, (_, i) => `line ${i + 1}\n`).join("")
    c.insert("a ")
    c.paste(big)
    c.insert(" b")
    c.home()
    c.right()
    c.right()
    expect(c.beforeCursor()).toBe("a ")
    c.right()
    expect(c.beforeCursor()).toBe("a [Pasted 12 lines]")
    c.left()
    expect(c.beforeCursor()).toBe("a ")
    // Typing at its edge goes beside it; the paste is still sent.
    c.insert("x")
    expect(c.take()).toBe(`a x${big} b`)
    // Delete at its start, and Backspace at its end, take it whole.
    c.insert("a ")
    c.paste(big)
    c.home()
    c.right()
    c.right()
    c.delete()
    expect(c.text()).toBe("a ")
    c.paste(big)
    c.backspace()
    expect(c.text()).toBe("a ")
  })

  // Pasted ESC, BEL and backspace went to the renderer as they were, and
  // a tab took no column, so the cursor sat left of where it showed.
  test("control characters go; a tab shows as spaces and the cursor counts them", () => {
    const c = new Composer()
    c.paste("x\x1b[31my\x07\b\x7f")
    expect(c.text()).toBe("x[31my")
    c.clear()
    c.insert("a\tb")
    expect(c.layout(20)).toEqual({ rows: ["a    b"], cursor: [0, 6] })
    c.left()
    expect(c.layout(20).cursor).toEqual([0, 5])
    expect(c.take()).toBe("a\tb")
  })

  test("layout wraps and places the cursor", () => {
    const c = new Composer()
    c.insert("abcdef\ngh")
    expect(c.layout(4)).toEqual({ rows: ["abcd", "ef", "gh"], cursor: [2, 2] })
    c.set("abcd")
    expect(c.layout(4).cursor).toEqual([1, 0])
  })

  // The owner: the input split words across rows ("implement / ation",
  // "eval / uations", "b / unsen-cli", "researcx / h").
  test("the input wraps by word; only a word longer than a row breaks", () => {
    const c = new Composer()
    const message =
      "research how the bunsen-cli implementation runs its evaluations, then implement the same for h7 and explain where the researcx happens"
    c.insert(message)
    const { rows, cursor } = c.layout(30)
    expect(rows).toEqual([
      "research how the bunsen-cli ",
      "implementation runs its ",
      "evaluations, then implement ",
      "the same for h7 and explain ",
      "where the researcx happens",
    ])
    expect(rows.join("")).toBe(message)
    expect(cursor).toEqual([4, 26])
    for (const row of rows) expect(row.length).toBeLessThanOrEqual(30)
    // A word longer than a row is the only one cut.
    c.set("see https://example.com/a/very/long/path/that/goes/on ok")
    expect(c.layout(20).rows).toEqual(["see ", "https://example.com/", "a/very/long/path/tha", "t/goes/on ok"])
    // A space at the edge hangs: the next word starts the next row.
    c.set("abcd efgh")
    expect(c.layout(4)).toEqual({ rows: ["abcd", "efgh", ""], cursor: [2, 0] })
  })

  test("Up and Down move across wrapped rows, keeping the column", () => {
    const c = new Composer()
    c.insert("one two three four five six")
    expect(c.layout(10).rows).toEqual(["one two ", "three four", "five six"])
    expect(c.layout(10).cursor).toEqual([2, 8])
    c.up()
    expect(c.layout(10).cursor).toEqual([1, 8])
    c.up()
    // A shorter row: its end, still on it.
    expect(c.layout(10).cursor).toEqual([0, 7])
    c.insert("!")
    expect(c.text()).toBe("one two! three four five six")
    c.down()
    expect(c.layout(10).cursor[0]).toBe(1)
    c.down()
    expect(c.layout(10).cursor[0]).toBe(2)
    c.end()
    // On the last row Down goes on to history, as before.
    c.down()
    expect(c.text()).toBe("one two! three four five six")
  })

  test("a paste's placeholder is never split across rows", () => {
    const c = new Composer()
    c.insert("look at this ")
    c.paste(Array.from({ length: 12 }, (_, i) => `line ${i}`).join("\n"))
    c.insert(" and fix it")
    const { rows } = c.layout(20)
    expect(rows).toContain("[Pasted 12 lines] ")
    expect(rows.join("")).toBe("look at this [Pasted 12 lines] and fix it")
  })

  test("characters outside the BMP move and delete whole", () => {
    const c = new Composer()
    c.insert("a😀b")
    c.left()
    c.backspace()
    expect(c.text()).toBe("ab")
  })
})

describe("recall history", () => {
  test("keeps the newest 100 messages, and images only in the newest 5", () => {
    const c = new Composer()
    const image = { media_type: "image/png", data: "AAAA" }
    for (let i = 0; i < 150; i++) {
      c.insert(`message ${i} `)
      c.attach(image)
      c.takeMessage()
    }
    expect(c.recallSize()).toEqual({ messages: 100, withImages: 5 })
    // The newest still sends its image again; an older one keeps only its text.
    c.up()
    expect(c.text()).toBe("message 149 [Image #1]")
    expect(c.images()).toEqual([image])
    for (let i = 0; i < 5; i++) c.up()
    expect(c.text()).toBe("message 144 [Image #1]")
    expect(c.images()).toEqual([])
  })

  test("a draft kept while a sent message is recalled leaves the recall as it is", () => {
    const c = new Composer()
    c.insert("sent")
    c.takeMessage("status")
    c.up()
    c.keep({ text: "not sent", cursor: 8, pastes: [] })
    expect(c.text()).toBe("sent")
    expect(c.recalling()).toBe(true)
    expect(c.draft()).toBeUndefined()
    expect(c.recalledPick()).toBe("status")
    c.down()
    expect(c.text()).toBe("not sent")
  })

  test("two drafts kept with the same text are two, each with its own pick", () => {
    const c = new Composer()
    c.keep({ text: "/status", cursor: 7, pastes: [] }, "status")
    c.keep({ text: "/status", cursor: 7, pastes: [] })
    c.up()
    expect(c.recalledPick()).toBeUndefined()
    c.up()
    expect(c.text()).toBe("/status")
    expect(c.recalledPick()).toBe("status")
  })

  test("a recalled command's pick stays while arguments are typed, and goes with the command", () => {
    const c = new Composer()
    c.keep({ text: "/status", cursor: 7, pastes: [] }, "status")
    c.up()
    c.insert(" now")
    expect(c.recalledPick()).toBe("status")
    for (let i = 0; i < 11; i++) c.backspace()
    c.insert("/status now")
    expect(c.recalledPick()).toBeUndefined()
  })

  test("a kept draft recalled and sent with its text as it was is not kept on", () => {
    const c = new Composer()
    c.keep({ text: "kept", cursor: 4, pastes: [] })
    c.up()
    // Delete at the end changes nothing.
    c.delete()
    c.takeMessage()
    expect(c.recallSize().messages).toBe(1)
  })

  test("a kept draft is never trimmed away, and keeps its images", () => {
    const c = new Composer()
    const image = { media_type: "image/png", data: "AAAA" }
    c.keep({ text: "[Image #1]", cursor: 10, pastes: [{ label: "[Image #1]", image }] })
    for (let i = 0; i < 150; i++) {
      c.insert(`message ${i}`)
      c.takeMessage()
    }
    for (let i = 0; i < 101; i++) c.up()
    expect(c.text()).toBe("[Image #1]")
    expect(c.images()).toEqual([image])
  })
})

describe("paste detection", () => {
  test("typing passes keys on one by one", () => {
    const burst = new Burst()
    expect(burst.key(char("h"), 0)).toEqual([])
    // A held key says when it came.
    expect(burst.key(char("i"), 80)).toEqual([{ key: char("h"), at: 0 }])
    // Enter after a pause sends.
    expect(burst.key(key("enter"), 160)).toEqual([{ key: char("i"), at: 80 }, { key: key("enter") }])
    expect(burst.deadline()).toBeUndefined()
  })

  test("two keys pressed together are still typing", () => {
    const burst = new Burst()
    burst.key(char("o"), 0)
    burst.key(char("k"), 5)
    expect(burst.tick(30)).toEqual([
      { key: char("o"), at: 0 },
      { key: char("k"), at: 5 },
    ])
    expect(burst.key(key("enter"), 60)).toEqual([{ key: key("enter") }])
  })

  test("a fast run with enters is one paste, even in chunks", () => {
    const burst = new Burst()
    const run: [number, ReturnType<typeof key>][] = [
      [0, char("a")],
      [1, char("b")],
      [2, char("c")],
      // The console hands the rest over a little later.
      [40, key("enter")],
      [41, char("d")],
      [42, key("enter")],
    ]
    for (const [at, k] of run) expect(burst.key(k, at)).toEqual([])
    expect(burst.tick(60)).toEqual([])
    expect(burst.tick(200)).toEqual([{ paste: "abc\rd\r", at: 0 }])
  })

  // The console's next chunk came after the first was handed on (the
  // timer ran first): its leading Enter sent half the paste.
  test("an Enter right after a paste was handed on goes on with the paste; later it sends", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    const flushed = 2 + WINDOW_MS + 30
    expect(burst.tick(flushed)).toEqual([{ paste: "abc", at: 0 }])
    expect(burst.key(key("enter"), flushed + 5)).toEqual([])
    burst.key(char("d"), flushed + 6)
    // It is the same paste: it came when the paste's first key did.
    expect(burst.tick(flushed + 500)).toEqual([{ paste: "\rd", at: 0 }])
    expect(burst.key(key("enter"), flushed + 5000)).toEqual([{ key: key("enter") }])
  })

  // The next chunk got its own time: dropped by the switch guard, a
  // paste's first chunk was followed into the new draft by the rest.
  test("a short chunk that goes on a paste is that paste, from its first key", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    const flushed = 2 + WINDOW_MS + 30
    expect(burst.tick(flushed)).toEqual([{ paste: "abc", at: 0 }])
    burst.key(char("d"), flushed + 5)
    expect(burst.tick(flushed + 500)).toEqual([{ paste: "d", at: 0 }])
  })

  // A one-key chunk that went on a paste ended its window: the console's
  // Enter after it sent the paste's first lines (Windows, no bracketed paste).
  test("a one-key chunk of a paste keeps the paste's window for the next", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    expect(burst.tick(82)).toEqual([{ paste: "abc", at: 0 }])
    burst.key(char("d"), 90)
    expect(burst.tick(102)).toEqual([{ paste: "d", at: 0 }])
    expect(burst.key(key("enter"), 115)).toEqual([])
    expect(burst.tick(500)).toEqual([{ paste: "\r", at: 0 }])
    // The window is not stretched: an Enter later than it after the paste sends.
    burst.key(char("e"), 520)
    expect(burst.key(key("enter"), 600)).toEqual([{ key: char("e"), at: 520 }, { key: key("enter") }])
  })

  // Each typed key re-armed the paste: letters 120 ms apart all took the
  // first paste's time, and a switch guard dropped every one.
  test("keys typed one at a time after a paste go on it once at most", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    const flushed = 2 + WINDOW_MS + 30
    expect(burst.tick(flushed)).toEqual([{ paste: "abc", at: 0 }])
    const got: unknown[] = []
    let t = flushed + 5
    for (const c of "xyz") {
      got.push(...burst.key(char(c), t))
      got.push(...burst.tick(t + WINDOW_MS + 1))
      t += 120
    }
    expect(got).toEqual([
      { paste: "x", at: 0 },
      { key: char("y"), at: flushed + 125 },
      { key: char("z"), at: flushed + 245 },
    ])
  })

  test("a paste cut by a thread switch goes on as its rest, in chunks; later keys are typing", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    expect(untimed(burst.cut(3))).toEqual([{ paste: "abc" }])
    // One key of it is a paste still: its Enter must not send.
    burst.key(char("d"), 30)
    expect(untimed(burst.tick(42))).toEqual([{ paste: "d", rest: true }])
    expect(untimed(burst.key(key("enter"), 50))).toEqual([])
    expect(untimed(burst.tick(62))).toEqual([{ paste: "\r", rest: true }])
    // A chunk at paste speed says more may come, for the thread it began in: not for the input shown.
    for (const [at, c] of [[70, "e"], [71, "f"], [72, "g"]] as const) burst.key(char(c), at)
    expect(untimed(burst.tick(152))).toEqual([{ paste: "efg", rest: true }])
    expect(burst.resting(200)).toBe(true)
    expect(burst.busy(200)).toBe(false)
    expect(untimed(burst.key(key("enter"), 200))).toEqual([])
    expect(untimed(burst.tick(212))).toEqual([{ paste: "\r", rest: true }])
    expect(burst.resting(1000)).toBe(false)
    expect(untimed(burst.key(key("enter"), 1000))).toEqual([{ key: key("enter") }])
  })

  // A short chunk of the rest (two keys) must keep the rest going too: a
  // later chunk as typed keys would end with an Enter that sends the
  // input of the thread switched to.
  test("a two-key chunk of a paste's rest keeps it going", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    expect(untimed(burst.cut(3))).toEqual([{ paste: "abc" }])
    const out: Input[] = [...burst.key(char("d"), 70), ...burst.key(char("e"), 71), ...burst.tick(83)]
    out.push(...burst.key(char("f"), 120), ...burst.tick(133))
    out.push(...burst.key(key("enter"), 150), ...burst.tick(1000))
    expect(out.every((input) => "paste" in input && input.rest)).toBe(true)
    expect(out.map((input) => ("paste" in input ? input.paste : "")).join("")).toBe("def\r")
  })

  // The rest can come one key at a time, 65 ms apart: no chunk of it is
  // fast. Its Enter must still not send the input of the thread switched to.
  test("an Enter ending a run of keys right after a switch does not send", () => {
    for (const keys of [["d"], ["x", "d"]]) {
      const burst = new Burst()
      for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
      expect(untimed(burst.cut(3))).toEqual([{ paste: "abc" }])
      const out: Input[] = []
      let at = 3
      for (const c of keys) {
        at += 65
        out.push(...burst.tick(at), ...burst.key(char(c), at))
      }
      at += 65
      out.push(...burst.tick(at), ...burst.key(key("enter"), at), ...burst.tick(at + 1000))
      expect(out.some((input) => "key" in input && input.key.name === "enter")).toBe(false)
      expect(untimed(out).at(-1)).toEqual({ paste: "\r", rest: true })
    }
  })

  // The timer that hands on held keys ran late, or not at all, before the
  // next key came: each key must come out as if it had run on time.
  test("a paste's rest goes on when the timer ran late", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    expect(untimed(burst.cut(3))).toEqual([{ paste: "abc" }])
    const out: Input[] = []
    out.push(...burst.key(char("d"), 30))
    out.push(...burst.key(char("e"), 50))
    out.push(...burst.tick(62))
    out.push(...burst.key(key("enter"), 70))
    out.push(...burst.tick(1000))
    expect(out.every((input) => "paste" in input && input.rest)).toBe(true)
    expect(out.map((input) => ("paste" in input ? input.paste : "")).join("")).toBe("de\r")
  })

  test("an Enter right after a paste goes on with it when the timer ran late", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    // On time, the timer hands "abc" on at 82: an Enter 30 ms later is the paste going on.
    expect(untimed(burst.key(key("enter"), 112))).toEqual([{ paste: "abc" }])
    expect(untimed(burst.tick(1000))).toEqual([{ paste: "\r" }])
  })

  test("keys typed one by one after a thread switch do not keep a paste's rest going", () => {
    const burst = new Burst()
    burst.key(char("x"), 0)
    expect(untimed(burst.cut(5))).toEqual([{ paste: "x" }])
    // The first key right after the switch may be the paste's: it is its rest.
    burst.key(char("h"), 40)
    expect(untimed(burst.tick(52))).toEqual([{ paste: "h", rest: true }])
    // Typing goes on 60 to 120 ms apart: keys, and Enter sends.
    const typed: Input[] = []
    let at = 52
    for (const [gap, k] of [[60, char("i")], [120, char(" ")], [90, char("o")], [60, char("k")], [100, key("enter")]] as const) {
      at += gap
      typed.push(...burst.tick(at), ...burst.key(k, at))
    }
    typed.push(...burst.tick(at + 1000))
    expect(untimed(typed)).toEqual([{ key: char("i") }, { key: char(" ") }, { key: char("o") }, { key: char("k") }, { key: key("enter") }])
  })

  test("another key ends a paste's rest", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    burst.cut(3)
    expect(untimed(burst.key(key("left"), 10))).toEqual([{ key: key("left") }])
    burst.key(char("d"), 20)
    expect(untimed(burst.tick(200))).toEqual([{ key: char("d") }])
  })

  test("a key between a paste and a thread switch ends it", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    expect(untimed(burst.tick(90))).toEqual([{ paste: "abc" }])
    burst.key(ctrl("c"), 95)
    burst.cut(100)
    burst.key(char("d"), 110)
    expect(untimed(burst.tick(200))).toEqual([{ key: char("d") }])
  })

  test("keys held at a thread switch are a paste, and what comes right after is its rest", () => {
    const burst = new Burst()
    burst.key(char("x"), 0)
    burst.key(char("y"), 1)
    // A paste starting with `y` must not answer a card in front of the thread left.
    expect(untimed(burst.cut(2))).toEqual([{ paste: "xy" }])
    // A run of two may be a paste starting: its Enter must not send the next thread's input.
    expect(untimed(burst.key(key("enter"), 3))).toEqual([])
    expect(untimed(burst.tick(200))).toEqual([{ paste: "\r", rest: true }])
    expect(untimed(burst.key(key("enter"), 1000))).toEqual([{ key: key("enter") }])
  })

  test("a second thread switch during a paste's rest keeps it a rest", () => {
    const burst = new Burst()
    for (const [at, c] of [[0, "a"], [1, "b"], [2, "c"]] as const) burst.key(char(c), at)
    burst.cut(3)
    expect(untimed(burst.cut(20))).toEqual([])
    expect(burst.resting(60)).toBe(true)
    expect(untimed(burst.key(key("enter"), 60))).toEqual([])
    expect(untimed(burst.tick(300))).toEqual([{ paste: "\r", rest: true }])
  })

  test("a long paste typed in as keys takes linear time", () => {
    const burst = new Burst()
    const n = 200_000
    const start = performance.now()
    for (let i = 0; i < n; i++) burst.key(char("x"), i % 2)
    expect(performance.now() - start).toBeLessThan(2000)
    expect(burst.tick(1_000)).toEqual([{ paste: "x".repeat(n), at: 0 }])
  })

  test("a held character waits for its moment and other keys flush it", () => {
    const burst = new Burst()
    burst.key(char("y"), 0)
    expect(burst.deadline()).toBe(GAP_MS)
    expect(burst.key(key("escape"), 0)).toEqual([{ key: char("y"), at: 0 }, { key: key("escape") }])
    expect(burst.key(ctrl("c"), 0)).toEqual([{ key: ctrl("c") }])
  })
})
