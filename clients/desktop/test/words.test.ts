// The page knows some things only by the Rust core's words: why an answer
// did not count, and which question is the server's. The core's sources are
// read here, so that words changed there are changed here too.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { ServerError } from "../src/connection/client"
import type { ErrorCode } from "../src/protocol"
import { type Refusal, refusal } from "../src/state/asks"
import { TRUST_WORDS, trustedFolder } from "../src/state/trust"
import { trustPick } from "./mock_gate"

/** A source without its tests, its texts in one line. */
const source = (name: string) => readFileSync(join(import.meta.dir, "../src-tauri/src", name), "utf8").replaceAll("\r\n", "\n").split(/#\[cfg\(test\)\]\n(?:#\[allow.*\n)?mod tests \{/)[0]!.replace(/\\\n\s*/g, "")
const core = ["bridge.rs", "dialogs.rs", "gate.rs", "gate/asks.rs", "wire/asks.rs", "wire/lasting.rs"].map(source).join("\n")

test("each refusal of the core that the page tells apart is one it still says", () => {
  const said: [words: string, code: ErrorCode, kind: Refusal["kind"], text: string][] = [
    ["nothing waits for this answer: it was answered or withdrawn", "forbidden", "gone", "another window"],
    ["it came up less than a second ago: read it, then answer again", "forbidden", "early", "too soon"],
    ["answered less than a second after it came up: ask again", "forbidden", "early", "too soon"],
    ["declined in the system's dialog", "forbidden", "declined", "You said no"],
    ["another dialog waits for an answer already", "busy", "busy", "answer that one first"],
    ["too many dialogs were declined: wait a moment", "busy", "busy", "wait a moment, then"],
    ["the edited input changes more than can be shown", "forbidden", "large", "make it shorter"],
    ["what the user said yes to has changed", "forbidden", "refused", "It changed while"],
  ]
  for (const [words, code, kind, text] of said) {
    expect(core).toContain(`"${words}"`)
    const read = refusal(new ServerError(code, words))
    expect(read.kind).toBe(kind)
    expect(read.text).toContain(text)
  }
})

test("the question whether to trust a folder has the words the core knows it by", () => {
  const { LOAD, START, TAKE, ...texts } = TRUST_WORDS
  for (const [name, text] of Object.entries(texts)) expect(core).toContain(`const ${name}: &str = "${text}";`)
  for (const pair of [LOAD, START, TAKE]) for (const text of pair.flat()) expect(core).toContain(`"${text}"`)
})

test("the folder is read out of each of the server's questions, whatever its name", () => {
  const { CLAUDE, CLAUDE_ENV, ENV, AGENT, AGENT_CLAUDE, AGENT_ENV, LOAD, START, TAKE } = TRUST_WORDS
  const pick = (title: string, known: typeof LOAD | typeof START | typeof TAKE) => ({ kind: "pick" as const, title, options: known.map(([label, description]) => ({ label, description })) })
  for (const folder of ["/w", "C:\\w", "/w? Codex", `/w? ${CLAUDE}`]) {
    for (const why of [CLAUDE, CLAUDE + CLAUDE_ENV, ENV]) expect(trustedFolder(pick(`Trust ${folder}? ${why}`, LOAD))).toBe(folder)
    for (const more of ["", AGENT_CLAUDE, AGENT_ENV, AGENT_CLAUDE + AGENT_ENV]) for (const known of [START, TAKE]) expect(trustedFolder(pick(`Trust ${folder}? Codex${AGENT}${more}`, known))).toBe(folder)
  }
  expect(trustedFolder(trustPick("/w"))).toBe("/w")
  for (const title of [`Trust ? ${CLAUDE}`, `Trust /w ${CLAUDE}`, `/w? ${CLAUDE}`, `Trust /w? ${CLAUDE} Press 1.`, `Trust /w? ${CLAUDE_ENV}`]) expect(trustedFolder(pick(title, LOAD))).toBeUndefined()
  expect(trustedFolder(pick(`Trust /w? ${CLAUDE}`, START))).toBeUndefined()
  expect(trustedFolder(pick(`Trust /w? Codex${AGENT}`, LOAD))).toBeUndefined()
  expect(trustedFolder({ ...trustPick("/w"), options: trustPick("/w").options.slice(0, 1) })).toBeUndefined()
})
