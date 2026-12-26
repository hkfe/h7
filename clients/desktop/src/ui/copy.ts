// What a selection in the transcript copies. The rows are laid out side by
// side, and a browser puts each part of such a row on a line of its own and
// copies the line numbers too: this writes a row as one line, as it reads.

/** What of a DOM node this needs, so it is tested without a page. */
export interface Node {
  nodeType: number
  nodeName: string
  nodeValue: string | null
  childNodes: ArrayLike<Node>
  getAttribute?: (name: string) => string | null
}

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
 * as it is, `mark` before what follows it, on the same line. Elsewhere white space is one space, as it is drawn.
 */
export function copied(root: Node): string {
  // Kept in pieces: looking at the end of one long string for each row is slow.
  const out: string[] = []
  /** Line breaks at the end so far. */
  let breaks = 0
  /** White space came, and is written if more text follows on the line. */
  let space = false
  /** A list item's `- ` or mark was the last written: its first paragraph goes on the same line. */
  let bullet = false

  const write = (text: string) => {
    if (text === "") return
    if (space && out.length > 0 && breaks === 0 && !bullet) out.push(" ")
    space = bullet = false
    out.push(text)
    let end = 0
    while (end < text.length && text[text.length - 1 - end] === "\n") end++
    breaks = end === text.length ? breaks + end : end
  }
  const newline = (count: number) => {
    space = false
    if (out.length === 0 || bullet || breaks >= count) return
    out.push("\n".repeat(count - breaks))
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
    const how = node.nodeType === ELEMENT ? node.getAttribute?.("data-copy") : undefined
    if (how === "none") return
    if (how === "mark") {
      write(`${Array.from(node.childNodes, copied).join("")} `)
      bullet = true
      return
    }
    if (how === "line") {
      newline(1)
      const parts = Array.from(node.childNodes, (child) => copied(child).trim())
      write(parts.filter((text) => text !== "").join(" "))
      return newline(1)
    }
    const lines = APART.has(name) ? 2 : LINES.has(name) ? 1 : 0
    if (lines > 0) newline(lines)
    if (CELLS.has(name) && breaks === 0 && out.length > 0) write("\t")
    if (name === "LI") {
      write("- ")
      bullet = true
    }
    const inside = pre || name === "PRE" || how === "pre"
    // A row of code that is empty is a line too.
    if (how === "pre" && Array.from(node.childNodes).every((child) => child.nodeType === TEXT && !child.nodeValue)) write("\n")
    for (const child of Array.from(node.childNodes)) walk(child, inside)
    // An item with nothing in it.
    bullet = false
    if (lines > 0) newline(lines)
  }
  walk(root, false)
  return out.join("").replace(/^\n+/, "").trimEnd()
}
