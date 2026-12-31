// What a selection copies. The rows are laid out side by side, and a browser
// puts each part of such a row on a line of its own and copies the line
// numbers too: this writes a row as one line, as it reads. `textOf` gives
// the same text for blocks that are not drawn.

import type { Agent } from "../model"
import { agentOutcome, batchAtWork, callState, launched, targetOf } from "../state/calls"
import type { Card } from "../state/cards"
import type { Page } from "../state/page"
import type { Tells } from "../state/tells"
import { type Inline, Markdown, type MdBlock } from "../view/markdown"
import { batchLine, type Bit, type Body, clean, liveRows, OPEN_ROWS, outcome, type Row, running, type Tool, toolView } from "../view/tools"
import type { Block, Item, ItemOf } from "../view/transcript"
import { hidesSome, oneLine, reveal, straight } from "../view/unseen"
import { clock, count, dur } from "../view/words"
import { foldMessage } from "./heights"

/** What of a DOM node this needs, so it is tested without a page. */
export interface Node {
  nodeType: number
  nodeName: string
  nodeValue: string | null
  childNodes: ArrayLike<Node>
  getAttribute?: (name: string) => string | null
}

// The selection

interface Selected {
  text: string
  /** Text alone, which the browser copies well itself. */
  prose: boolean
}

/** The selection of the page as the text it copies; none when there is none in `inside`. */
function selection(inside: Element): Selected | undefined {
  const selection = getSelection()
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return undefined
  const from = selection.getRangeAt(0)
  if (!from.intersectsNode(inside)) return undefined
  const around = from.commonAncestorContainer
  const parent = around instanceof Element ? around : around.parentElement
  // A part of one escape is the whole character.
  const was = parent?.closest("[data-was]")?.getAttribute("data-was")
  if (was) return { text: was, prose: false }
  const piece = document.createElement("div")
  piece.append(from.cloneContents())
  const prose = !piece.querySelector('[data-was], [data-copy]:not([data-copy="none"])')
  // The element all of it is in is not among what was cloned.
  if (parent?.matches('[data-copy="line"]')) piece.dataset.copy = "line"
  else if (parent?.closest('pre, [data-copy="pre"]')) piece.dataset.copy = "pre"
  return { text: copied(piece), prose }
}

/** What a copy of the selection in `inside` gives; empty with none. */
export const selectedText = (inside: Element): string => selection(inside)?.text ?? ""

/** The transcript's `copy` event. */
export const copySelection = (event: ClipboardEvent & { currentTarget: Element }) => copyIn(event, event.currentTarget)

/** Has `event` copy what is selected in `inside`. Prose alone copies as the browser does it, with its formatting. */
export function copyIn(event: ClipboardEvent, inside: Element) {
  const found = selection(inside)
  if (!found || found.prose || !event.clipboardData) return
  event.clipboardData.setData("text/plain", found.text)
  event.preventDefault()
}

/** Whether the selection holds a character that was written out as an escape, or one that does not show at all; the user's own messages aside. */
export function selectsUnseen(): boolean {
  const selection = getSelection()
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return false
  const range = selection.getRangeAt(0)
  if (Array.from(document.querySelectorAll(".escape")).some((escape) => range.intersectsNode(escape))) return true
  const around = range.commonAncestorContainer
  if ((around instanceof Element ? around : around.parentElement)?.closest(".user")) return false
  const piece = range.cloneContents()
  piece.querySelectorAll(".user").forEach((message) => message.remove())
  return hidesSome(piece.textContent ?? "")
}

/** What ctrl+a selects first: a code block, the rows under a tool, what an approval asks. */
const BLOCK = "[data-block], .card-body"

/** The block that has the focus or, where the focus says nothing, the caret. `pressed`: where the mouse was pressed last, as WebKit leaves no caret after a click on a selection. */
function blockHere(pressed: Element | undefined): Element | undefined {
  const focused = document.activeElement
  const caret = getSelection()?.anchorNode ?? (pressed?.isConnected ? pressed : undefined)
  const nowhere = !focused || focused === document.body || focused.matches(".transcript")
  const at = nowhere ? (caret instanceof Element ? caret : caret?.parentElement) : focused
  // On its copy button, or on the line of a tool that is open.
  const beside = at?.closest(".copy-at")?.parentElement ?? (at?.matches(".tool") ? at.parentElement : undefined)
  return at?.closest(BLOCK) ?? beside?.querySelector(":scope > .copy-box [data-block], :scope > [data-block]") ?? undefined
}

/** The block selected last, and how its selection read: WebKit may move the ends a little. */
let last: { block: Element; text: string } | undefined

/** Selects the block with the focus or the caret; false when there is none, or it is selected already. */
export function selectBlock(pressed?: Element): boolean {
  const block = blockHere(pressed)
  const selection = getSelection()
  if (!block || !selection) return false
  if (last?.block === block && !selection.isCollapsed && selection.toString() === last.text) return false
  selection.selectAllChildren(block)
  last = { block, text: selection.toString() }
  return true
}

// The clipboard

/**
 * Puts `text` on the clipboard, from a click or a key: false when the
 * webview did not. A `copy` event of its own, which needs no permission in
 * any of the three webviews and no secure context.
 */
export function copyText(text: string): boolean {
  let done = false
  const put = (event: ClipboardEvent) => {
    event.clipboardData?.setData("text/plain", text)
    event.preventDefault()
    // Before the window's own.
    event.stopImmediatePropagation()
    done = event.clipboardData !== null
  }
  window.addEventListener("copy", put, { capture: true })
  try {
    // What it answers says nothing: with nothing selected WebKit copies this and says false.
    document.execCommand("copy")
    return done
  } finally {
    window.removeEventListener("copy", put, { capture: true })
  }
}

/** Said of a copy that holds what the window does not show, or wrote out. */
export const AS_IT_WAS = "Copied as it was, with characters that do not show"

/** Copies `text` and says so, or that it could not; `part`: not all of it came. With nothing to copy the clipboard stays as it is. */
export function copyAndTell(tells: Tells, text: string, part = false) {
  const said = part ? "Copied the part that is here" : "Copied"
  if (text === "") tells.tell("Nothing to copy")
  else if (copyText(text)) tells.tell(!hidesSome(text) ? said : part ? `${said}, with characters that do not show` : AS_IT_WAS)
  else tells.tell("Could not copy", "warn")
}

// The context menu's choices

export type Choice = "copy" | "link" | "all"

/** What is under the pointer or the focus when the menu is asked for. */
export interface Under {
  /** Something is selected. */
  selected: boolean
  /** The whole address of a link. */
  url?: string
  /** It is in the chat. */
  chat: boolean
}

/** What the menu offers there, in its order; nothing: it does not open. */
export function choices(under: Under): Choice[] {
  const all: [Choice, boolean][] = [
    ["copy", under.selected],
    ["link", under.url !== undefined],
    ["all", under.chat],
  ]
  return all.filter(([, offered]) => offered).map(([choice]) => choice)
}

/** Where a menu `size` long starts so that it ends inside `room`: at the pointer, or before it. */
export const menuAt = (pointer: number, size: number, room: number): number => Math.max(0, pointer + size <= room ? pointer : Math.min(pointer, room) - size)

// A row's parts, the same for what is drawn and what is copied

/** The most of one row that is drawn; a file on one line may have millions. */
export const ROW_CHARS = 5000

/** What stands after a row that is longer than is drawn. */
export const over = (row: Row): string | undefined => (row.text.length > ROW_CHARS ? `… ${count(row.text.length - ROW_CHARS, "more character")}` : undefined)

/** The rows of `body` that show when at most `limit` do. */
export function rowsShown(body: Body, limit = body.rows.length): readonly Row[] {
  const { rows, hiddenAt } = body
  if (rows.length <= limit) return rows
  return hiddenAt === "start" ? rows.slice(-limit) : rows.slice(0, limit)
}

/** All that opens under `tool`, for its copy button; a diff keeps its signs, which its lines mean nothing without. `cut`: not all of it came. */
export function outputOf(tool: Tool): { text: string; cut: boolean } {
  const body = outcome(tool, true).open
  // H7's own note that it cut the text is no line of it.
  const lines = (body?.rows ?? []).filter((row) => row.cut !== "h7").map((row) => (body!.kind === "diff" ? `${row.sign ?? " "}${row.text}` : row.text))
  return { text: lines.join("\n"), cut: body?.rows.some((row) => row.cut) ?? false }
}

// Nodes as text

const ELEMENT = 1
const TEXT = 3

/** Elements that start on a line of their own. */
const LINES = new Set(["DIV", "LI", "UL", "OL", "TR", "TABLE", "ARTICLE", "SECTION", "HR"])
/** Those with an empty line before and after. */
const APART = new Set(["P", "PRE", "H1", "H2", "H3", "H4", "H5", "H6", "BLOCKQUOTE"])
const CELLS = new Set(["TD", "TH"])

/**
 * The text of `root`. In it, `data-copy` says how an element is copied:
 * `none` not at all, `line` its parts with a space between, `pre` its text
 * as it is, `mark` before what follows it, on the same line; `data-was` is
 * copied in place of the element, `data-n` is a list item's number.
 * Elsewhere white space is one space, as it is drawn.
 */
export function copied(root: Node): string {
  const written = writer()
  written.add(root)
  return written.end().text
}

/** Writes one node after the other as `copied` does. */
function writer() {
  // Kept in pieces: looking at the end of one long string for each row is slow.
  const out: string[] = []
  let length = 0
  /** The end of the last text that was asked for as it is: white space up to here stays. */
  let kept = 0
  /** Line breaks at the end so far. */
  let breaks = 0
  /** White space came, and is written if more text follows on the line. */
  let space = false
  /** A list item's `- ` or mark was the last written: its first paragraph goes on the same line. */
  let bullet = false

  const push = (text: string) => {
    out.push(text)
    length += text.length
  }
  const write = (text: string) => {
    if (text === "") return
    if (space && out.length > 0 && breaks === 0 && !bullet) push(" ")
    space = bullet = false
    push(text)
    let end = 0
    while (end < text.length && text[text.length - 1 - end] === "\n") end++
    breaks = end === text.length ? breaks + end : end
  }
  const newline = (count: number) => {
    space = false
    if (out.length === 0 || bullet || breaks >= count) return
    push("\n".repeat(count - breaks))
    breaks = count
  }
  const walk = (node: Node, pre: boolean) => {
    if (node.nodeType === TEXT) {
      const text = node.nodeValue ?? ""
      if (pre) return write(text)
      const spaced = text.replace(/[ \t\r\n]+/g, " ")
      if (spaced.startsWith(" ")) space = true
      write(spaced.trim())
      if (spaced.length > 1 && spaced.endsWith(" ")) space = true
      return
    }
    const name = node.nodeName.toUpperCase()
    if (name === "BR") return write("\n")
    const attribute = (key: string) => (node.nodeType === ELEMENT ? node.getAttribute?.(key) : undefined) ?? undefined
    const how = attribute("data-copy")
    if (how === "none") return
    const was = attribute("data-was")
    if (was !== undefined) {
      write(was)
      kept = length
      return
    }
    if (how === "mark") {
      write(`${Array.from(node.childNodes, copied).join("")} `)
      bullet = true
      return
    }
    if (how === "line") {
      newline(1)
      const parts = Array.from(node.childNodes, (child) => {
        const part = writer()
        part.add(child)
        return part.end()
      }).filter((part) => part.text !== "")
      write(parts.map((part) => part.text).join(" "))
      if (parts.at(-1)?.kept) kept = length
      return newline(1)
    }
    const lines = APART.has(name) ? 2 : LINES.has(name) ? 1 : 0
    if (lines > 0) newline(lines)
    if (CELLS.has(name) && breaks === 0 && out.length > 0) write("\t")
    if (name === "LI") {
      const n = attribute("data-n")
      write(n === undefined ? "- " : `${n}. `)
      bullet = true
    }
    const inside = pre || name === "PRE" || how === "pre"
    const children = Array.from(node.childNodes)
    // A row of code that is empty is a line too.
    if (how === "pre" && children.every((child) => child.nodeType === TEXT && !child.nodeValue)) write("\n")
    for (const child of children) walk(child, inside)
    // An item with nothing in it.
    bullet = false
    if (lines > 0) newline(lines)
  }
  return {
    add: (node: Node) => walk(node, false),
    /** All of it; `kept`: it ends in text that was asked for as it is. */
    end() {
      const all = out.join("")
      const text = (all.slice(0, kept) + all.slice(kept).trimEnd()).replace(/^\n+/, "")
      return { text, kept: kept > 0 && all.slice(kept).trim() === "" }
    },
  }
}

// Blocks as text: nodes like those rows.tsx and markdown.tsx draw, with only
// what `copied` looks at, so there is one set of rules for both.
// test/copy_drawn.test.ts holds the two to each other.

type Attributes = Record<string, string | undefined>

const words = (text: string): Node => ({ nodeType: TEXT, nodeName: "#text", nodeValue: text, childNodes: [] })

const element = (name: string, attributes: Attributes, children: Node[]): Node => ({
  nodeType: ELEMENT,
  nodeName: name,
  nodeValue: null,
  childNodes: children,
  getAttribute: (key) => attributes[key] ?? null,
})
const div = (...children: Node[]) => element("DIV", {}, children)
const pre = (name: string, text: string) => element(name, { "data-copy": "pre" }, text === "" ? [] : [words(text)])

/** What the drawing knows beside the transcript: a tool's line says it. */
export interface Around {
  /** The thread's subagents. */
  agents?: readonly Agent[]
  /** The card each call waits on, by the call's id. */
  asked?: ReadonlyMap<string, Card>
  now?: number
}

/** `blocks` as a copy of all of them drawn gives them, with what `page` has open. */
export function textOf(blocks: readonly Block[], page: Page, around: Around = {}): string {
  const written = writer()
  for (const block of blocks) written.add(blockNode(block, page, around))
  return written.end().text
}

/** Whether what `textOf` gives of `blocks` holds a character that is drawn as an escape, as in a tool's line, or not at all; the user's own messages aside. */
export function textUnseen(blocks: readonly Block[], page: Page, around: Around = {}): boolean {
  const unseen = (item: Item): boolean => {
    if (item.kind === "user") return false
    if (isTool(item) && reveal(targetOf(item.tool, around.agents?.find((a) => a.id === item.tool.id))).some((piece) => piece.escape)) return true
    // Most answers hold none, and need not be read as Markdown for it.
    if (item.kind === "assistant" && !hidesSome(clean(item.text))) return false
    return hidesSome(copied(itemNode(item, page, around)))
  }
  return blocks.some((block) => (!block.folded || page.isOpen(block.key)) && block.items.some(unseen))
}

/** An answer for its copy button: the Markdown as it was written, without the control characters the page leaves out as well. */
export const answerOf = (text: string): string => clean(text)

const isTool = (item: Item): item is ItemOf<"tool"> => item.kind === "tool"

function blockNode(block: Block, page: Page, around: Around): Node {
  const items = () => div(...block.items.map((item) => itemNode(item, page, around)))
  if (!block.folded) return items()
  const tools = block.items.filter(isTool).map((item) => item.tool)
  const line = batchLine(tools)
  const work = batchAtWork(tools, around.agents ?? [], around.asked ?? new Map())
  const drawn = lineNode(count(line.count, "tool"), line.words, work ? work.words : came(line.right, line.time))
  return page.isOpen(block.key) ? div(drawn, items()) : div(drawn)
}

function itemNode(item: Item, page: Page, around: Around): Node {
  switch (item.kind) {
    case "user": {
      const text = page.isOpen(item.key) ? item.text.replace(/\n$/, "") : foldMessage(item.text).text
      return div(pre("DIV", text), element("DIV", { "data-copy": "line" }, (item.context ?? []).map((source) => element("SPAN", {}, [words(source)]))))
    }
    case "assistant": {
      const markdown = new Markdown()
      markdown.update(item.text, !item.done)
      return div(...(item.by === undefined ? [] : [div(words(item.by))]), ...markdown.blocks.map(markdownNode))
    }
    case "route":
      return item.body && page.isOpen(item.key) ? div(div(words(item.text)), pre("DIV", straight(item.body.trim()))) : div(words(item.text))
    case "thinking": {
      const line = div(words(item.ms === undefined ? "Thought" : `Thought for ${Math.max(1, Math.round(item.ms / 1000))}s`))
      const text = straight(item.text.trim())
      return text && page.isOpen(item.key) ? div(line, pre("DIV", text)) : div(line)
    }
    case "notice":
      return pre("DIV", straight(item.text))
    case "tool":
      return toolNode(item, page, around)
  }
}

const came = (right: readonly Bit[], time?: string) => right.map((bit) => bit.text).join("") + (time ? `${right.length > 0 ? ", " : ""}${time}` : "")

const lineNode = (verb: string, target: string, result: string) =>
  element("DIV", { "data-copy": "line" }, [
    element("SPAN", {}, [words(verb)]),
    element("BDI", {}, reveal(target).map((piece) => (piece.escape ? element("SPAN", { "data-was": piece.was }, []) : words(piece.text)))),
    element("SPAN", {}, [words(result)]),
  ])

const rowNode = (row: Row) => {
  const more = over(row)
  return div(pre("SPAN", row.text.slice(0, ROW_CHARS)), ...(more ? [element("SPAN", {}, [words(more)])] : []))
}

function toolNode(item: ItemOf<"tool">, page: Page, { agents, asked, now = Date.now() }: Around): Node {
  const { tool } = item
  const agent = agents?.find((a) => a.id === tool.id)
  const card = asked?.get(tool.id)
  const limit = page.rowsShown(item.key)
  const view = toolView(tool.name, tool.view)
  const result = running(tool) ? undefined : outcome(tool, limit > OPEN_ROWS)
  const state = callState(tool, agent, card)
  const since = tool.started ?? agent?.started_at
  const past = (at: number) => Math.max(0, now - at)
  let end: string
  if (state === "waiting") end = `waiting for you${card?.at ? `, ${clock(past(card.at))}` : ""}`
  else if (state === "running") end = [oneLine(agent?.action ?? ""), since ? dur(past(since)) : ""].filter(Boolean).join(", ")
  else {
    const shown = agent && launched(tool) ? agentOutcome(agent) : result
    end = came(shown?.right ?? [], shown?.time)
  }
  const rows = [
    ...(running(tool) ? liveRows(tool) : []),
    ...(result?.shown ? rowsShown(result.shown) : []),
    ...(result?.open && page.isOpen(item.key) ? rowsShown(result.open, limit) : []),
  ]
  return div(lineNode(view.verb, targetOf(tool, agent), end), div(...rows.map(rowNode)))
}

function markdownNode(block: MdBlock): Node {
  switch (block.kind) {
    case "paragraph":
      return element("P", {}, block.inline.map(inlineNode))
    case "heading":
      return element(`H${block.level}`, {}, block.inline.map(inlineNode))
    case "code":
      return element("PRE", {}, [words(block.text)])
    case "quote":
      return element("BLOCKQUOTE", {}, block.blocks.map(markdownNode))
    case "rule":
      return element("HR", {}, [])
    case "table": {
      const row = (cells: Inline[][]) => element("TR", {}, cells.map((cell) => element("TD", {}, cell.map(inlineNode))))
      return div(element("TABLE", {}, [row(block.head), ...block.rows.map(row)]))
    }
    case "list":
      return element(
        block.ordered ? "OL" : "UL",
        {},
        block.items.map((item, i) => {
          const mark = item.task === undefined ? [] : [element("SPAN", { "data-copy": "mark" }, [words(item.task ? "✓" : "□")])]
          return element("LI", { "data-n": block.ordered ? String(block.start + i) : undefined }, [...mark, ...item.blocks.map(markdownNode)])
        }),
      )
  }
}

function inlineNode(piece: Inline): Node {
  switch (piece.kind) {
    case "text":
      return words(piece.text)
    case "code":
      return element("CODE", {}, [words(piece.text)])
    case "break":
      return element("BR", {}, [])
    default:
      return element("SPAN", {}, piece.children.map(inlineNode))
  }
}
