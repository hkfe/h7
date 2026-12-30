// The page knows some things only by the Rust core's words: why an answer
// did not count. The core's sources are read here, so that words changed there are changed here too.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { type ErrorCode, ServerError } from "../src/connection/errors"
import { type Refusal, refusal } from "../src/state/asks"

/** A source without its tests, its texts in one line. */
const source = (name: string) => readFileSync(join(import.meta.dir, "../src-tauri/src", name), "utf8").replaceAll("\r\n", "\n").split(/#\[cfg\(test\)\]\n(?:#\[allow.*\n)?mod tests \{/)[0]!.replace(/\\\n\s*/g, "")
const core = ["dialogs.rs", "wire/relay.rs", "wire/gate.rs", "wire/asks.rs", "wire/lasting.rs"].map(source).join("\n")

test("each refusal of the core that the page tells apart is one it still says", () => {
  const said: [words: string, code: ErrorCode, kind: Refusal["kind"], text: string][] = [
    ["nothing waits for this answer: it was answered or withdrawn", "forbidden", "gone", "another window"],
    ["it came up less than a second ago: read it, then answer again", "forbidden", "early", "too soon"],
    ["answered less than a second after it came up: ask again", "forbidden", "early", "too soon"],
    ["declined in the system's dialog", "forbidden", "declined", "You said no"],
    ["another dialog waits for an answer already", "busy", "busy", "answer that one first"],
    ["too many dialogs were declined: wait a moment", "busy", "busy", "wait a moment, then"],
    ["what the user said yes to has changed", "forbidden", "refused", "It changed while"],
    ["the edited input changes more than can be shown", "forbidden", "large", "make it shorter"],
  ]
  for (const [words, code, kind, text] of said) {
    expect(core).toContain(`"${words}"`)
    const read = refusal(new ServerError(code, words))
    expect(read.kind).toBe(kind)
    expect(read.text).toContain(text)
  }
})
