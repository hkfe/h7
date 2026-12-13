// A small Markdown renderer for answers, full width: headings, lists,
// quotes, rules, fenced code in a shaded block with light highlighting,
// `code`, **bold**, *italic* and links. Anything else is shown as written.
// A half-streamed answer renders the same way: an open fence is a block
// still being written.

import { type Line, type Span, type Style, fill, span, wrapHanging } from "./text"

const CODE_SPAN: Style = { fg: "accent", bg: "code" }
const STRING: Style = { fg: "green", bg: "code" }
const KEYWORD: Style = { fg: "magenta", bg: "code" }
const COMMENT: Style = { dim: true, italic: true, bg: "code" }
const PLAIN_CODE: Style = { bg: "code" }
const BLOCK: Style = { bg: "code" }

/** `text` as rows of at most `columns`. */
export function markdownLines(text: string, columns: number): Line[] {
  columns = Math.max(4, columns)
  const out: Line[] = []
  let fence: string | undefined
  let blank = false
  const push = (rows: Line[]) => {
    if (blank && out.length > 0) out.push([])
    blank = false
    out.push(...rows)
  }
  for (const source of text.replace(/\r/g, "").split("\n")) {
    const trimmed = source.trimStart()
    if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) {
      if (fence === undefined) {
        fence = trimmed.replace(/^[`~]+/, "").trim().toLowerCase()
        blank = true
        push([fill([span(fence ? ` ${fence}` : "", { dim: true, bg: "code" })], columns, BLOCK)])
      } else {
        fence = undefined
        out.push(fill([], columns, BLOCK))
        blank = true
      }
      continue
    }
    if (fence !== undefined) {
      const rows = wrapHanging([span(" ", PLAIN_CODE), ...codeLine(source, fence)], columns - 1)
      out.push(...rows.map((row) => fill([...row, span(" ", PLAIN_CODE)], columns, BLOCK)))
      continue
    }
    if (trimmed === "") {
      blank = true
      continue
    }
    push(blockRows(source, columns))
  }
  return out
}

function blockRows(raw: string, columns: number): Line[] {
  const trimmed = raw.trimStart()
  const indent = " ".repeat(Math.min(raw.length - trimmed.length, 8))
  const heading = /^(#{1,6})\s+(.*)$/.exec(trimmed)
  if (heading) {
    const style: Style = heading[1]!.length <= 2 ? { bold: true, fg: "accent" } : { bold: true }
    return wrapHanging([span(""), ...inline(heading[2]!.replace(/\s+#+\s*$/, ""), style)], columns)
  }
  if (/^([-*_])(\s*\1){2,}\s*$/.test(trimmed)) return [[span("─".repeat(columns), { fg: "border" })]]
  if (trimmed.startsWith(">")) {
    return wrapHanging([span("▌ ", { fg: "border" }), ...inline(trimmed.replace(/^>\s?/, ""), { dim: true, italic: true })], columns)
  }
  const bullet = /^[-*+]\s+/.exec(trimmed)
  if (bullet) {
    const rest = trimmed.slice(bullet[0].length)
    const task = /^\[([ xX])\]\s+/.exec(rest)
    const marker = task ? (task[1] === " " ? "[ ] " : "[x] ") : "• "
    const body = task ? rest.slice(task[0].length) : rest
    return wrapHanging([span(`${indent}${marker}`, { dim: true }), ...inline(body, undefined)], columns)
  }
  const numbered = /^(\d+[.)])\s+/.exec(trimmed)
  if (numbered) {
    return wrapHanging([span(`${indent}${numbered[1]} `, { dim: true }), ...inline(trimmed.slice(numbered[0].length), undefined)], columns)
  }
  return wrapHanging([span(indent), ...inline(trimmed, undefined)], columns)
}

/** Inline `code`, **bold**, *italic*, [links](url) and bare URLs on top of `base`. */
export function inline(text: string, base: Style | undefined): Span[] {
  const spans: Span[] = []
  let rest = text
  const link = (label: string, url: string) => {
    spans.push(span(label, { ...base, fg: "accent", underline: true, link: url }))
  }
  while (rest.length > 0) {
    const m = /`|\*\*|\*|__|\[([^\]]+)\]\(([^)\s]+)\)|https?:\/\/[^\s)>\]]+/.exec(rest)
    if (!m) break
    const at = m.index
    const token = m[0]
    if (token.startsWith("[")) {
      if (at > 0) spans.push(span(rest.slice(0, at), base))
      link(m[1]!, m[2]!)
      if (m[2] !== m[1]) spans.push(span(` (${m[2]})`, { ...base, dim: true }))
      rest = rest.slice(at + token.length)
      continue
    }
    if (token.startsWith("http")) {
      if (at > 0) spans.push(span(rest.slice(0, at), base))
      const url = token.replace(/[.,;:!?]+$/, "")
      link(url, url)
      rest = rest.slice(at + url.length)
      continue
    }
    const after = rest.slice(at + token.length)
    const end = after.indexOf(token)
    if (end <= 0) {
      spans.push(span(rest.slice(0, at + token.length), base))
      rest = after
      continue
    }
    if (at > 0) spans.push(span(rest.slice(0, at), base))
    const style: Style =
      token === "`" ? { ...base, ...CODE_SPAN } : token === "*" ? { ...base, italic: true } : { ...base, bold: true }
    spans.push(span(after.slice(0, end), style))
    rest = after.slice(end + token.length)
  }
  if (rest.length > 0) spans.push(span(rest, base))
  return merge(spans)
}

const KEYWORDS = new Set(
  (
    "as async await break case catch class const continue def do elif else enum export extends false fi fn for " +
    "from func function if impl import in interface let local loop match mod mut new nil None null pub return " +
    "self Self static struct super switch then this throw trait true True False try type use var where while with yield"
  ).split(" "),
)

const HASH_COMMENTS = new Set(
  (
    "sh bash zsh shell console python py ruby rb yaml yml toml powershell ps1 pwsh r perl make makefile " +
    "dockerfile nix conf ini"
  ).split(" "),
)
const DASH_COMMENTS = new Set(["lua", "luau", "sql", "haskell", "hs"])

/** One line of a fenced block, lightly highlighted; `+`/`-` lines of a diff. */
export function codeLine(raw: string, lang: string): Line {
  raw = raw.replace(/\t/g, "    ")
  if (lang === "diff") {
    const first = raw[0]
    const style: Style =
      first === "+" ? { fg: "green", bg: "code" } : first === "-" ? { fg: "red", bg: "code" } : first === "@" ? COMMENT : PLAIN_CODE
    return [span(raw, style)]
  }
  const spans: Span[] = []
  const chars = [...raw]
  let word = ""
  const flush = () => {
    if (word) spans.push(span(word, KEYWORDS.has(word) ? KEYWORD : PLAIN_CODE))
    word = ""
  }
  let i = 0
  while (i < chars.length) {
    const c = chars[i]!
    const rest = chars.slice(i).join("")
    if (rest.startsWith("//") || (HASH_COMMENTS.has(lang) && c === "#") || (DASH_COMMENTS.has(lang) && rest.startsWith("--"))) {
      flush()
      spans.push(span(rest, COMMENT))
      break
    }
    if (c === '"' || (c === "'" && lang !== "rust" && lang !== "rs") || c === "`") {
      flush()
      const close = chars.indexOf(c, i + 1)
      const end = close === -1 ? chars.length : close + 1
      spans.push(span(chars.slice(i, end).join(""), STRING))
      i = end
      continue
    }
    if (/[\p{L}\p{N}_]/u.test(c)) {
      word += c
    } else {
      flush()
      spans.push(span(c, PLAIN_CODE))
    }
    i++
  }
  flush()
  return merge(spans)
}

/** Joins neighbouring spans of the same style. */
function merge(spans: Span[]): Span[] {
  const out: Span[] = []
  for (const s of spans) {
    const last = out[out.length - 1]
    if (last && JSON.stringify(last.style) === JSON.stringify(s.style)) last.text += s.text
    else out.push({ ...s })
  }
  return out
}
