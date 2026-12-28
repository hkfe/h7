// The words after a thought's line (0.5's thinking plugin, as #1463 left them).

import { expect, test } from "bun:test"

import { thoughtWordsOn } from "../src/state/app"
import { thoughtWords } from "../src/view/thought"

test("a thought's words are its first sentence's first words, without the lead-in, cut well", () => {
  const cases: [string, string][] = [
    ["I need to parse argv first. Then the flags.", "parse argv first"],
    ["I need to parse argv first.\nThen the flags.", "parse argv first"],
    ["Let me look at the parser and the lexer and the tests", "look at the parser and the lexer…"],
    ["", ""],
    ["Fix it", "fix it"],
    // A sentence that goes on says so, and does not end on a loose word.
    ["The reproduction shows 34 failures in 300 runs, always at one spot.", "the reproduction shows 34 failures in 300 runs…"],
    ["The staging test fails at the same rate without my change.", "the staging test fails at the same rate…"],
    ["Look at what was said and so to the end", "look at what was said…"],
    // A dot in a word is part of it.
    ["Reading parse.rs next. Then more.", "reading parse.rs next"],
    // Lead-ins come off in the list's order.
    ["Okay, so the flags come next.", "the flags come next"],
  ]
  for (const [text, words] of cases) expect([text, thoughtWords(text)]).toEqual([text, words])
})

test("the thinking.summary setting shows a thought's words unless it says off", () => {
  const setting = (value?: string, dflt?: string) => [{ id: "thinking.summary", ...(value ? { value } : {}), ...(dflt ? { default: dflt } : {}) }]
  const cases: [Parameters<typeof thoughtWordsOn>[0], boolean][] = [
    [undefined, true],
    [[], true],
    [setting(undefined, "visible"), true],
    [setting("off", "visible"), false],
    [setting(undefined, "off"), false],
    [setting("visible", "off"), true],
  ]
  for (const [settings, on] of cases) expect([settings, thoughtWordsOn(settings)]).toEqual([settings, on])
})
