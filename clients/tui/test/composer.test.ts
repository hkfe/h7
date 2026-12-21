import { describe, expect, test } from "bun:test"

import { Burst, GAP_MS, WINDOW_MS } from "../src/input/burst"
import { Composer } from "../src/input/composer"
import { char, ctrl, key } from "../src/input/key"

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
