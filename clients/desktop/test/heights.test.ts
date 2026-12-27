import { describe, expect, test } from "bun:test"

import { Watch } from "../src/state/watch"
import { apart, foldMessage, guess, Heights, USER_LINES } from "../src/ui/heights"
import { scrollMeans } from "../src/ui/scroll"
import type { Block, Item } from "../src/view/transcript"

const answer = (n: number, text = "one line"): Block => {
  const item: Item = { key: `assistant:${n}`, watch: new Watch(), kind: "assistant", text, done: true }
  return { key: item.key, items: [item], folded: false }
}
const list = (count: number) => Array.from({ length: count }, (_, i) => answer(i + 1))

/** Ten blocks, each measured `height` high. */
function measured(height = 100, count = 10): Heights {
  const heights = new Heights()
  const blocks = list(count)
  heights.set(blocks)
  for (const block of blocks) heights.measure(block.key, height)
  return heights
}

describe("the heights of a transcript", () => {
  test("add up from the top", () => {
    const heights = measured()
    expect(heights.top(0)).toBe(0)
    expect(heights.top(3)).toBe(300)
    expect(heights.total).toBe(1000)
  })

  test("a block is found by its place, and what is past either end is the block there", () => {
    const heights = measured()
    expect(heights.find(0)).toBe(0)
    expect(heights.find(99)).toBe(0)
    expect(heights.find(100)).toBe(1)
    expect(heights.find(-50)).toBe(0)
    expect(heights.find(5000)).toBe(9)
  })

  test("only the blocks near the screen are in its range", () => {
    const heights = measured()
    expect(heights.range(400, 200, 100)).toEqual({ first: 3, end: 8 })
    expect(heights.range(0, 200, 0)).toEqual({ first: 0, end: 3 })
  })

  test("a place past the end is the last screen", () => {
    const heights = measured()
    expect(heights.range(heights.total, 200, 0)).toEqual({ first: 8, end: 10 })
    // Less than a screen of them: all.
    expect(measured(10).range(100, 500, 0)).toEqual({ first: 0, end: 10 })
  })

  // The window hung: the block the reader was in was never drawn, so never measured.
  test("the block a place is in is drawn, however far below its guessed end the place is", () => {
    const heights = new Heights()
    heights.set(list(200))
    const y = heights.top(1) + 7562
    expect(heights.range(y, 800, 800).first).toBeGreaterThan(1)
    const near = heights.range(y, 800, 800, 1)
    expect(near.first).toBe(1)
    // Once it is measured, only what is near it.
    heights.measure(heights.key(1), 7984)
    const after = heights.range(heights.top(1) + 7562, 800, 800, 1)
    expect(after.first).toBe(1)
    expect(after.end).toBeLessThan(60)
    heights.forget()
    expect(heights.range(heights.total, 800, 0, 3).first).toBe(3)
    expect(heights.range(0, 800, 0, 150).end).toBe(151)
  })

  test("how many blocks lie between two ranges", () => {
    expect(apart({ first: 5, end: 6 }, { first: 100, end: 120 })).toBe(94)
    expect(apart({ first: 100, end: 120 }, { first: 5, end: 6 })).toBe(94)
    expect(apart({ first: 0, end: 50 }, { first: 40, end: 60 })).toBe(0)
  })

  test("nothing at all has an empty range", () => {
    const heights = new Heights()
    expect(heights.range(0, 500, 500)).toEqual({ first: 0, end: 0 })
    expect(heights.total).toBe(0)
  })

  test("a height measured is news once, and stays with its block when others come before it", () => {
    const heights = new Heights()
    const blocks = list(3)
    heights.set(blocks)
    expect(heights.measure("assistant:2", 500)).toBe(true)
    expect(heights.measure("assistant:2", 500.2)).toBe(false)
    heights.set([answer(9), ...blocks])
    expect(heights.top(3) - heights.top(2)).toBe(500)
    expect(heights.at("assistant:2")).toBe(2)
    expect(heights.at("gone")).toBeUndefined()
  })

  test("another width makes every height a guess again", () => {
    const heights = measured(500, 2)
    heights.forget()
    expect(heights.total).toBe(guess(answer(1)) * 2)
  })

  test("a long answer is thought higher than a short one", () => {
    expect(guess(answer(1, "word ".repeat(2000)))).toBeGreaterThan(guess(answer(1)) * 10)
    expect(guess(answer(1, "a\nb\nc"))).toBeGreaterThan(guess(answer(1, "abc")))
  })

  test("a block that grew is guessed again", () => {
    const heights = new Heights()
    heights.set([answer(1)])
    const before = heights.total
    heights.set([answer(1, "a\n".repeat(50))])
    expect(heights.total).toBeGreaterThan(before)
  })

  test("a hundred thousand blocks are placed in no time", () => {
    const heights = new Heights()
    heights.set(list(100_000))
    const start = performance.now()
    for (let i = 0; i < 20; i++) {
      heights.measure(`assistant:${i + 1}`, 1000 + i)
      heights.range(heights.total / 2, 900, 900)
    }
    expect(performance.now() - start).toBeLessThan(1000)
  })
})

describe("a long message of yours", () => {
  test("a short one shows whole, without its last line break", () => {
    expect(foldMessage("a\nb\n")).toEqual({ text: "a\nb", more: 0 })
    const full = Array(USER_LINES).fill("x").join("\n")
    expect(foldMessage(full)).toEqual({ text: full, more: 0 })
  })

  test("one of many lines shows the first, and how many more there are", () => {
    const folded = foldMessage(Array.from({ length: 20 }, (_, i) => `line ${i + 1}`).join("\n"))
    expect(folded.text.split("\n")).toHaveLength(USER_LINES)
    expect(folded.more).toBe(20 - USER_LINES)
  })

  test("one very long line is cut too, between characters", () => {
    const folded = foldMessage("😀".repeat(3000))
    expect(folded.more).toBeGreaterThan(0)
    expect(folded.text.length).toBeLessThan(2000)
    expect(folded.text.replaceAll("😀", "")).toBe("")
  })
})

describe("a scroll", () => {
  /** Drags up from the end `steps` times by `by` pixels, as the transcript does it; how far from the end it is then. */
  const drag = (by: number, steps = 40) => {
    let [left, seen, following] = [0, 0, true]
    for (let i = 0; i < steps; i++) {
      left += by
      const means = scrollMeans({ left, up: left > seen + 1, following, selected: false })
      if (means === "none") continue
      following = means === "end" || means === "follow"
      if (following) left = 0
      seen = left
    }
    return left
  }

  test("however slow, up from the end, adds up and leaves it", () => {
    expect([1, 2, 3, 10].map((by) => drag(by))).toEqual([40, 80, 120, 400])
  })

  test("back at the end follows it again, but not while text is selected", () => {
    expect(scrollMeans({ left: 1, up: false, following: false, selected: false })).toBe("end")
    expect(scrollMeans({ left: 1, up: false, following: false, selected: true })).toBe("place")
    // The chat grew: nobody scrolled.
    expect(scrollMeans({ left: 300, up: false, following: true, selected: false })).toBe("follow")
  })
})
