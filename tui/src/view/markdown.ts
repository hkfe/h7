// A small Markdown renderer for answers: headings, lists with hanging
// indents, quotes, rules, fenced code in a shaded block with its language
// and syntax colours, `code`, **bold**, *italic* and links. Anything else
// is shown as written. A half-streamed answer renders the same way: an
// open fence is a block still being written.

import { type Line, type Span, type Style, fill, span, wrapHanging } from "./text"

const CODE_SPAN: Style = { fg: "blue", bg: "highlight" }
const BLOCK: Style = { bg: "code" }
const PLAIN_CODE: Style = { fg: "fg", bg: "code" }
const STRING: Style = { fg: "green", bg: "code" }
const KEYWORD: Style = { fg: "magenta", bg: "code" }
const NUMBER: Style = { fg: "orange", bg: "code" }
const CALL: Style = { fg: "blue", bg: "code" }
const TYPE: Style = { fg: "cyan", bg: "code" }
const PUNCT: Style = { fg: "muted", bg: "code" }
const COMMENT: Style = { fg: "dim", italic: true, bg: "code" }
const LINK: Style = { fg: "cyan", underline: true }

/** Columns of padding inside a code block, each side. */
const CODE_PAD = 2

/** `text` as rows of at most `columns`. */
export function markdownLines(text: string, columns: number): Line[] {
  columns = Math.max(8, columns)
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
        const label = fence ? [span(" ".repeat(CODE_PAD), BLOCK), span(fence, { fg: "dim", bg: "code" })] : []
        push([fill(label, columns, BLOCK)])
      } else {
        fence = undefined
        out.push(fill([], columns, BLOCK))
        blank = true
      }
      continue
    }
    if (fence !== undefined) {
      const pad = span(" ".repeat(CODE_PAD), BLOCK)
      const rows = wrapHanging([pad, ...codeLine(source, fence)], columns - CODE_PAD)
      // Wrapped rows start with an unstyled indent: it goes on the block too.
      out.push(...rows.map((row) => fill(row.map((s) => (s.style ? s : span(s.text, BLOCK))), columns, BLOCK)))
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
  const depth = Math.min(raw.length - trimmed.length, 8)
  const indent = " ".repeat(depth)
  const heading = /^(#{1,6})\s+(.*)$/.exec(trimmed)
  if (heading) {
    const level = heading[1]!.length
    const style: Style = level <= 2 ? { bold: true, fg: "accent" } : level === 3 ? { bold: true, fg: "fg" } : { bold: true, fg: "muted" }
    return wrapHanging([span(""), ...inline(heading[2]!.replace(/\s+#+\s*$/, ""), style)], columns)
  }
  if (/^([-*_])(\s*\1){2,}\s*$/.test(trimmed)) return [[span("─".repeat(columns), { fg: "border" })]]
  if (trimmed.startsWith(">")) {
    const body = inline(trimmed.replace(/^>\s?/, ""), { fg: "muted", italic: true })
    return hanging(span("▎ ", { fg: "border" }), body, columns)
  }
  const bullet = /^[-*+]\s+/.exec(trimmed)
  if (bullet) {
    const rest = trimmed.slice(bullet[0].length)
    const task = /^\[([ xX])\]\s+/.exec(rest)
    const done = task !== null && task[1] !== " "
    const marker = task ? (done ? "✓ " : "○ ") : depth >= 2 ? "◦ " : "• "
    const body = task ? rest.slice(task[0].length) : rest
    return hanging(span(`${indent}${marker}`, { fg: done ? "green" : "accent" }), inline(body, done ? { fg: "muted", strike: true } : undefined), columns)
  }
  const numbered = /^(\d+[.)])\s+/.exec(trimmed)
  if (numbered) {
    return hanging(span(`${indent}${numbered[1]} `, { fg: "accent" }), inline(trimmed.slice(numbered[0].length), undefined), columns)
  }
  return wrapHanging([span(indent), ...inline(trimmed, undefined)], columns)
}

/** `body` after `marker`, wrapped rows lining up after the marker. */
function hanging(marker: Span, body: Span[], columns: number): Line[] {
  return wrapHanging([marker, ...body], columns)
}

/** Inline `code`, **bold**, *italic*, [links](url) and bare URLs on top of `base`. */
export function inline(text: string, base: Style | undefined): Span[] {
  const spans: Span[] = []
  let rest = text
  const link = (label: string, url: string) => {
    spans.push(span(label, { ...base, ...LINK, link: url }))
  }
  while (rest.length > 0) {
    const m = /`|\*\*|\*|__|\[([^\]]+)\]\(([^)\s]+)\)|https?:\/\/[^\s)>\]]+/.exec(rest)
    if (!m) break
    const at = m.index
    const token = m[0]
    if (token.startsWith("[")) {
      if (at > 0) spans.push(span(rest.slice(0, at), base))
      link(m[1]!, m[2]!)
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
    // `*` next to a space is not emphasis (a * b).
    if (end <= 0 || (token === "*" && /^\s/.test(after))) {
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
    "and as async await break case catch class const continue def defer del do elif else enum except export extends " +
    "false fi finally fn for from func function go if impl import in interface is let local loop match mod mut new nil " +
    "None not null or package pass pub raise return self Self static struct super switch then this throw trait true " +
    "True False try type typeof use var void where while with yield"
  ).split(" "),
)

const HASH_COMMENTS = new Set(
  (
    "sh bash zsh shell console python py ruby rb yaml yml toml powershell ps1 pwsh r perl make makefile " +
    "dockerfile nix conf ini"
  ).split(" "),
)
const DASH_COMMENTS = new Set(["lua", "luau", "sql", "haskell", "hs"])

/** One line of a fenced block with syntax colours; `+`/`-` lines of a diff. */
export function codeLine(raw: string, lang: string): Line {
  raw = raw.replace(/\t/g, "    ")
  if (lang === "diff") {
    const first = raw[0]
    const style: Style =
      first === "+" ? { fg: "green", bg: "code" } : first === "-" ? { fg: "red", bg: "code" } : first === "@" ? { fg: "cyan", bg: "code" } : PLAIN_CODE
    return [span(raw, style)]
  }
  const spans: Span[] = []
  const chars = [...raw]
  let word = ""
  const flush = (next: string | undefined) => {
    if (!word) return
    let style = PLAIN_CODE
    if (KEYWORDS.has(word)) style = KEYWORD
    else if (/^\d[\d_.]*[a-z]*$/i.test(word) || /^0x[\da-f]+$/i.test(word)) style = NUMBER
    else if (next === "(" || next === "!") style = CALL
    else if (/^[A-Z][a-z0-9]+[A-Za-z0-9]*$/.test(word)) style = TYPE
    spans.push(span(word, style))
    word = ""
  }
  let i = 0
  while (i < chars.length) {
    const c = chars[i]!
    const rest = chars.slice(i).join("")
    if (rest.startsWith("//") || (HASH_COMMENTS.has(lang) && c === "#") || (DASH_COMMENTS.has(lang) && rest.startsWith("--"))) {
      flush(undefined)
      spans.push(span(rest, COMMENT))
      break
    }
    if (c === '"' || (c === "'" && lang !== "rust" && lang !== "rs") || c === "`") {
      flush(undefined)
      let end = i + 1
      while (end < chars.length && chars[end] !== c) end += chars[end] === "\\" ? 2 : 1
      end = Math.min(chars.length, end + 1)
      spans.push(span(chars.slice(i, end).join(""), STRING))
      i = end
      continue
    }
    if (/[\p{L}\p{N}_]/u.test(c)) {
      word += c
    } else {
      flush(c)
      spans.push(span(c, c === " " ? PLAIN_CODE : PUNCT))
    }
    i++
  }
  flush(undefined)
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
