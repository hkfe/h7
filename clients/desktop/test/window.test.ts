// The window's keys, and what its bars say.

import { expect, test } from "bun:test"

import type { Agent } from "../src/protocol"
import type { Card } from "../src/state/cards"
import { beside, boxKey, closesPicker, composes, menuKey, outsideKey, type Pressed, reloads, repeats, windowKey } from "../src/ui/keys"
import { agentSays, agentState, linkSays, shortPath, titleOf, waitSays } from "../src/ui/says"

const press = (key: string, more: Partial<Pressed> = {}): Pressed => ({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, ...more })

const agent = (change: Partial<Agent> = {}): Agent => ({ id: "a1", n: 1, name: "audit", kind: "", state: "running", started_at: 1000, tools: 0, tokens: 0, todos: [], ...change })

test("ctrl+r is the chat list everywhere, cmd+r too, a plain r nothing", () => {
  for (const inside of [true, false]) {
    expect(windowKey(press("r", { ctrlKey: true }), inside)).toBe("chats")
    expect(windowKey(press("R", { ctrlKey: true }), inside)).toBe("chats")
    expect(windowKey(press("r", { metaKey: true }), inside)).toBe("chats")
    expect(windowKey(press("r"), inside)).toBeUndefined()
  }
})

test("Esc and the key that opened it close the chat list, but not while a character is composed", () => {
  expect(closesPicker(press("Escape"))).toBe(true)
  expect(closesPicker(press("r", { ctrlKey: true }))).toBe(true)
  expect(closesPicker(press("r", { metaKey: true }))).toBe(true)
  expect(closesPicker(press("r"))).toBe(false)
  expect(closesPicker(press("Escape", { isComposing: true }))).toBe(false)
})

test("no key reloads the page", () => {
  expect(reloads(press("F5"))).toBe(true)
  expect(reloads(press("r", { ctrlKey: true }))).toBe(true)
  // Without the cache, in WebView2.
  expect(reloads(press("R", { ctrlKey: true, shiftKey: true }))).toBe(true)
  expect(reloads(press("r"))).toBe(false)
})

test("inside a subagent Esc goes back and the brackets step; outside they are nobody's", () => {
  expect(windowKey(press("Escape"), true)).toBe("back")
  expect(windowKey(press("["), true)).toBe("previous")
  expect(windowKey(press("]"), true)).toBe("next")
  for (const key of ["Escape", "[", "]"]) expect(windowKey(press(key), false)).toBeUndefined()
})

test("a bracket typed with AltGr counts, one with ctrl alone or in a word being composed does not", () => {
  expect(windowKey(press("[", { ctrlKey: true, altKey: true }), true)).toBe("previous")
  expect(windowKey(press("]", { altKey: true }), true)).toBe("next")
  expect(windowKey(press("[", { ctrlKey: true }), true)).toBeUndefined()
  expect(windowKey(press("[", { metaKey: true }), true)).toBeUndefined()
  expect(windowKey(press("Escape", { isComposing: true }), true)).toBeUndefined()
})

const CTRL = { ctrlKey: true }
const META = { metaKey: true }
const ALT = { altKey: true }
const SHIFT = { shiftKey: true }

test("the text box's keys", () => {
  expect(boxKey(press("Enter"))).toBe("send")
  for (const more of [CTRL, META]) expect(boxKey(press("Enter", more))).toBe("steer")
  for (const more of [CTRL, META]) expect(boxKey(press("Enter", { ...more, ...ALT }))).toBe("line")
  expect(boxKey(press("Enter", ALT))).toBe("line")
  // The box's own line.
  expect(boxKey(press("Enter", SHIFT))).toBeUndefined()
  expect(boxKey(press("j", CTRL))).toBe("line")
  expect(boxKey(press("Escape"))).toBe("leave")
  expect(boxKey(press("ArrowUp"))).toBe("up")
  expect(boxKey(press("ArrowDown"))).toBe("down")
  for (const key of ["Escape", "ArrowUp", "ArrowDown"]) for (const more of [CTRL, META, ALT, SHIFT]) expect(boxKey(press(key, more))).toBeUndefined()
  for (const key of ["j", "a", "Tab", "Backspace"]) expect(boxKey(press(key))).toBeUndefined()
})

test("an open menu has its keys first, ctrl+Enter and cmd+Enter too; the arrows are the box's when it has no rows", () => {
  for (const more of [{}, CTRL, META]) expect(menuKey(press("Enter", more), 3)).toBe("choose")
  for (const more of [SHIFT, ALT]) expect(menuKey(press("Enter", more), 3)).toBeUndefined()
  expect(menuKey(press("Tab"), 3)).toBe("complete")
  expect(menuKey(press("Escape"), 0)).toBe("close")
  expect([menuKey(press("ArrowUp"), 3), menuKey(press("ArrowDown"), 3)]).toEqual(["up", "down"])
  expect([menuKey(press("ArrowUp"), 0), menuKey(press("ArrowDown"), 0)]).toEqual([undefined, undefined])
  for (const key of ["Tab", "Escape", "ArrowUp"]) for (const more of [CTRL, META, ALT, SHIFT]) expect(menuKey(press(key, more), 3)).toBeUndefined()
  expect(menuKey(press("a"), 3)).toBeUndefined()
})

test("Enter and Esc held down act once; a held shift+Enter makes lines", () => {
  const held = (key: string, more: Partial<Pressed> = {}, repeat = true) => repeats({ ...press(key, more), repeat })
  expect([held("Enter"), held("Enter", CTRL), held("Escape")]).toEqual([true, true, true])
  expect([held("Enter", SHIFT), held("Enter", ALT), held("ArrowUp"), held("a")]).toEqual([false, false, false, false])
  expect([held("Enter", {}, false), held("Escape", {}, false)]).toEqual([false, false])
})

test("the Enter that ends an IME's word is the IME's", () => {
  expect(composes({ isComposing: true, keyCode: 13 })).toBe(true)
  expect(composes({ isComposing: false, keyCode: 229 })).toBe(true)
  expect(composes({ isComposing: false, keyCode: 13 })).toBe(false)
})

test("a character typed outside the box goes in, with option on a Mac and AltGr elsewhere; a space and a shortcut do not", () => {
  for (const mac of [true, false]) {
    expect(outsideKey(press("x"), false, mac)).toBe("type")
    expect(outsideKey(press("X", SHIFT), false, mac)).toBe("type")
    expect(outsideKey(press("Dead"), false, mac)).toBe("type")
    expect(outsideKey(press("@", { ctrlKey: true, altKey: true }), true, mac)).toBe("type")
    for (const more of [CTRL, META, { altKey: true, metaKey: true }]) expect(outsideKey(press("x", more), false, mac)).toBeUndefined()
    for (const key of [" ", "Enter", "ArrowUp", "F5"]) expect(outsideKey(press(key), false, mac)).toBeUndefined()
    expect(outsideKey(press("Escape"), false, mac)).toBe("leave")
    expect(outsideKey(press("Escape", CTRL), false, mac)).toBeUndefined()
  }
  expect(outsideKey(press("@", ALT), false, true)).toBe("type")
  expect(outsideKey(press("f", ALT), false, false)).toBeUndefined()
})

test("the subagents beside one, none past either end or beside one that is gone", () => {
  const list = [agent({ id: "a" }), agent({ id: "b" }), agent({ id: "c" })]
  expect(beside(list, "b", 1)?.id).toBe("c")
  expect(beside(list, "b", -1)?.id).toBe("a")
  expect(beside(list, "a", -1)).toBeUndefined()
  expect(beside(list, "c", 1)).toBeUndefined()
  expect(beside(list, "gone", 1)).toBeUndefined()
  expect(beside(list, "gone", -1)).toBeUndefined()
})

test("each state of the link says so, and offers a button only when nothing comes by itself soon", () => {
  expect(linkSays("connected", undefined)).toBeUndefined()
  expect(linkSays("reconnecting", undefined)).toEqual({ mark: "working", text: "Reconnecting to h7-server" })
  expect(linkSays("stopped", undefined)).toMatchObject({ text: "h7-server stopped", button: "Start it now" })
  expect(linkSays("stopped", undefined)?.hint).toBe("waiting for it to start again")
  // Why the user's own try failed: the button did something.
  expect(linkSays("stopped", "cannot start h7-server: disk full")).toMatchObject({ hint: "cannot start h7-server: disk full", button: "Start it now" })
  expect(linkSays("gone", "refused")).toEqual({ mark: "failed", text: "No connection to h7-server", hint: "refused", button: "Try again" })
})

test("while the user's own try runs there is no button to press again", () => {
  for (const status of ["stopped", "gone"] as const) expect(linkSays(status, "refused", true)).toEqual({ mark: "working", text: "Connecting to h7-server" })
})

test("a subagent's line and state", () => {
  expect(agentSays(agent()).mark).toBe("working")
  expect(agentSays(agent({ state: "waiting" })).text).toBe("It is waiting for you: answer it in the main chat")
  expect(agentSays(agent({ state: "done" })).mark).toBe("done")
  expect(agentSays(agent({ state: "failed" })).mark).toBe("failed")
  expect(agentState(agent(), 53_000)).toBe("running 0:52, read-only")
  expect(agentState(agent({ state: "done", ended_at: 66_000 }), 0)).toBe("done, 1:05")
})

test("what waits for you is said in a line, and nothing while nothing does", () => {
  const bash: Card = { kind: "approval", requestId: "r", tool: "Bash", input: { command: "x".repeat(9000) } }
  const question: Card = { kind: "question", requestId: "q", questions: [{ question: "Which?", header: "Pick\u202e", multi_select: false, options: [] }] }
  expect(waitSays([])).toBe("")
  expect(waitSays([bash])).toBe("Claude waits for you: Bash command. Answer it in the main chat.")
  expect(waitSays([question, bash])).toBe("Claude waits for you: Pick<U+202E>, 1 of 2. Answer it in the main chat.")
})

test("a long path keeps its end, with the system's own separator", () => {
  expect(shortPath("/")).toBe("/")
  expect(shortPath("/srv/api")).toBe("/srv/api")
  expect(shortPath("/Users/kim/work/acme-api")).toBe("…/work/acme-api")
  expect(shortPath("C:\\Users\\kim\\work\\acme-api")).toBe("…\\work\\acme-api")
})

test("a question's card is called by its header, and several by what they are", () => {
  const asks = (...headers: string[]): Card => ({ kind: "question", requestId: "q", questions: headers.map((header) => ({ question: "Which?", header, multi_select: false, options: [] })) })
  expect(titleOf(asks("Colour"))).toBe("Colour")
  expect(titleOf(asks(""))).toBe("Question")
  expect(titleOf(asks("Colour", "Size"))).toBe("h7 has questions")
})

test("whether to trust a folder is said before what Claude waits for, as it is in front", () => {
  const bash: Card = { kind: "approval", requestId: "r", tool: "Bash", input: { command: "ls" } }
  expect(waitSays([bash], "/w/a\u202eb")).toBe("H7 asks whether to trust the folder /w/a<U+202E>b.")
})
