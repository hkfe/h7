// A small Markdown renderer for answers: headings in
// bold, clean lists with hanging indents, quotes, rules, fenced code
// indented with light syntax colours (no box, no background), `code` in
// colour, **bold**, *italic* and links, and tables as aligned columns in
// light box lines. Anything else is shown as
// written. A half-streamed answer renders the same way: an open fence is
// a block still being written.

import { type Line, type Span, type Style, clip, plain, span, width, wrap, wrapHanging } from "./text"

const CODE_SPAN: Style = { fg: "code" }
const PLAIN_CODE: Style = { fg: "t1" }
const STRING: Style = { fg: "code_str" }
const KEYWORD: Style = { fg: "code_kw" }
const NUMBER: Style = { fg: "code" }
const CALL: Style = { fg: "t0" }
const TYPE: Style = { fg: "heading" }
const PUNCT: Style = { fg: "t2" }
const COMMENT: Style = { fg: "t3", italic: true }
const LINK: Style = { fg: "web", underline: true }
/** The answer's own text. */
const TEXT: Style = { fg: "assistant" }

/** Columns a code block is indented by. */
const CODE_PAD = 2

/** `text` as rows of at most `columns`. */
export function markdownLines(text: string, columns: number): Line[] {
  columns = Math.max(8, columns)
  const out: Line[] = []
  let fence: string | undefined
  /** The open fence's run (`` ``` ``, `~~~~`): only as long a run of it, alone, closes it. */
  let closer = ""
  let blank = false
  /** A fence just opened: its first row comes after a blank row. */
  let opened = false
  const push = (rows: Line[]) => {
    if (blank && out.length > 0) out.push([])
    blank = false
    out.push(...rows)
  }
  const sources = text.replace(/\r/g, "").split("\n")
  for (let at = 0; at < sources.length; at++) {
    const source = sources[at]!
    const trimmed = source.trimStart()
    // As CommonMark has it: a fence closes on a run of its own character at
    // least as long, with nothing after it; other fence-like lines are code.
    const run = /^(`{3,}|~{3,})(.*)$/.exec(trimmed)
    if (run && fence === undefined && !(run[1]![0] === "`" && run[2]!.includes("`"))) {
      fence = run[2]!.trim().toLowerCase()
      closer = run[1]!
      // A code block starts on a row of its own, a blank row apart.
      blank = out.length > 0
      opened = true
      continue
    }
    if (run && fence !== undefined && run[1]![0] === closer[0] && run[1]!.length >= closer.length && run[2]!.trim() === "") {
      fence = undefined
      blank = true
      continue
    }
    if (fence !== undefined) {
      const rows = wrapHanging([span(" ".repeat(CODE_PAD)), ...codeLine(source, fence)], columns)
      if (opened) push(rows)
      else out.push(...rows)
      opened = false
      continue
    }
    if (trimmed === "") {
      blank = true
      continue
    }
    // A table: a row of cells, then its `|---|:--:|` line, then rows.
    if (trimmed.includes("|") && isDivider(sources[at + 1])) {
      const rows = [source]
      let next = at + 2
      while (next < sources.length && sources[next]!.trim().includes("|") && !isDivider(sources[next])) rows.push(sources[next++]!)
      push(tableRows(rows, alignments(sources[at + 1]!), columns))
      at = next - 1
      continue
    }
    push(blockRows(source, columns))
  }
  return out
}

const BOX: Style = { fg: "t4" }
const HEAD: Style = { fg: "t0b", bold: true }

type Align = "left" | "center" | "right"

/** `|---|:--:|--:|`: a table's line under its header. */
function isDivider(line: string | undefined): boolean {
  if (line === undefined || !line.includes("-")) return false
  const cells = cellsOf(line)
  return cells.length > 0 && cells.every((c) => /^:?-{1,}:?$/.test(c.trim()))
}

function alignments(divider: string): Align[] {
  return cellsOf(divider).map((c) => {
    const s = c.trim()
    return s.startsWith(":") && s.endsWith(":") ? "center" : s.endsWith(":") ? "right" : "left"
  })
}

/** A table row's cells, without the outer pipes; `\|` stays in a cell. */
function cellsOf(row: string): string[] {
  let s = row.trim()
  if (s.startsWith("|")) s = s.slice(1)
  if (s.endsWith("|") && !s.endsWith("\\|")) s = s.slice(0, -1)
  return s.split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, "|"))
}

/**
 * A table in light box lines, its columns as wide as their widest cell.
 * Too wide for `columns`, the widest columns narrow and their cells wrap;
 * if even that is too wide, the rows are cut.
 */
function tableRows(source: string[], align: Align[], columns: number): Line[] {
  const rows = source.map(cellsOf)
  const n = Math.max(align.length, ...rows.map((r) => r.length))
  const cells = rows.map((r, i) => Array.from({ length: n }, (_, c) => inline(r[c] ?? "", i === 0 ? HEAD : TEXT)))
  const widths = Array.from({ length: n }, (_, c) => Math.max(1, ...cells.map((r) => width(plain(r[c]!)))))
  // Borders: `│ a │ b │` is 3 per column and 1.
  const room = columns - (3 * n + 1)
  while (widths.reduce((a, b) => a + b, 0) > room) {
    const widest = widths.indexOf(Math.max(...widths))
    if (widths[widest]! <= 3) break
    widths[widest]!--
  }
  const rule = (l: string, m: string, r: string): Line => [span(l + widths.map((w) => "─".repeat(w + 2)).join(m) + r, BOX)]
  const out: Line[] = [rule("┌", "┬", "┐")]
  cells.forEach((row, i) => {
    const wrapped = row.map((cell, c) => (cell.length > 0 ? wrap(cell, widths[c]!) : [[]]))
    const height = Math.max(...wrapped.map((w) => w.length))
    for (let k = 0; k < height; k++) {
      const line: Line = [span("│", BOX)]
      wrapped.forEach((rowsOfCell, c) => {
        const text = rowsOfCell[k] ?? []
        const gap = Math.max(0, widths[c]! - width(plain(text)))
        const a = align[c] ?? "left"
        const before = a === "right" ? gap : a === "center" ? Math.floor(gap / 2) : 0
        line.push(span(" ".repeat(before + 1)), ...text, span(" ".repeat(gap - before + 1)), span("│", BOX))
      })
      out.push(clip(line, columns))
    }
    if (i === 0) out.push(rule("├", "┼", "┤"))
  })
  out.push(rule("└", "┴", "┘"))
  return out.map((line) => clip(line, columns))
}

function blockRows(raw: string, columns: number): Line[] {
  const trimmed = raw.trimStart()
  const depth = Math.min(raw.length - trimmed.length, 8)
  const indent = " ".repeat(depth)
  const heading = /^(#{1,6})\s+(.*)$/.exec(trimmed)
  if (heading) {
    const level = heading[1]!.length
    const style: Style = level === 1 ? { fg: "heading", bold: true, underline: true } : { fg: "heading", bold: true }
    return wrapHanging([span(""), ...inline(heading[2]!.replace(/\s+#+\s*$/, ""), style)], columns)
  }
  if (/^([-*_])(\s*\1){2,}\s*$/.test(trimmed)) return [[span("─".repeat(columns), { fg: "hair" })]]
  if (trimmed.startsWith(">")) {
    const body = inline(trimmed.replace(/^>\s?/, ""), { fg: "t2", italic: true })
    return hanging(span("│ ", { fg: "t4" }), body, columns)
  }
  const bullet = /^[-*+]\s+/.exec(trimmed)
  if (bullet) {
    const rest = trimmed.slice(bullet[0].length)
    const task = /^\[([ xX])\]\s+/.exec(rest)
    const done = task !== null && task[1] !== " "
    const marker = task ? (done ? "✓ " : "□ ") : depth >= 2 ? "◦ " : "• "
    const body = task ? rest.slice(task[0].length) : rest
    return hanging(span(`${indent}${marker}`, done ? { fg: "ok" } : { fg: "accent_dim" }), inline(body, done ? { fg: "t3", strike: true } : TEXT), columns)
  }
  const numbered = /^(\d+[.)])\s+/.exec(trimmed)
  if (numbered) {
    return hanging(span(`${indent}${numbered[1]} `, { fg: "accent_dim" }), inline(trimmed.slice(numbered[0].length), TEXT), columns)
  }
  return wrapHanging([span(indent), ...inline(trimmed, TEXT)], columns)
}

/** `body` after `marker`, wrapped rows lining up after the marker. */
function hanging(marker: Span, body: Span[], columns: number): Line[] {
  return wrapHanging([marker, ...body], columns)
}

/** A token `inline` looks for: an escape, a code span, emphasis, a link, a bare URL. */
const INLINE = /\\([!-\/:-@[-`{-~])|`|\*\*|\*|__|\[([^\]]+)\]\(([^)\s]+)\)|https?:\/\/[^\s)>\]]+/g

const blank = (c: string | undefined) => c === undefined || /\s/u.test(c)
const punct = (c: string | undefined) => c !== undefined && /[\p{P}\p{S}]/u.test(c)

/**
 * Whether an emphasis run with `before` and `after` around it may open
 * or close, as CommonMark says: `*` must touch the text it wraps, and `_`
 * never opens or closes inside a word.
 */
function flanks(token: string, before: string | undefined, after: string | undefined): { opens: boolean; closes: boolean } {
  const left = !blank(after) && (!punct(after) || blank(before) || punct(before))
  const right = !blank(before) && (!punct(before) || blank(after) || punct(after))
  if (token[0] !== "_") return { opens: left, closes: right }
  return { opens: left && (!right || punct(before)), closes: right && (!left || punct(after)) }
}

/**
 * Inline `code`, **bold**, *italic*, [links](url) and bare URLs on top of
 * `base`. Emphasis follows CommonMark's flanking rules and backslash
 * escapes, so globs, `**kwargs`, `snake__case` and `a * b` stay as written.
 */
export function inline(text: string, base: Style | undefined): Span[] {
  const spans: Span[] = []
  let literal = ""
  const flush = () => {
    if (literal) spans.push(span(literal, base))
    literal = ""
  }
  const link = (label: string, url: string) => {
    flush()
    spans.push(span(label, { ...base, ...LINK, link: url }))
  }
  const re = new RegExp(INLINE.source, "g")
  let i = 0
  while (i < text.length) {
    re.lastIndex = i
    const m = re.exec(text)
    if (!m) break
    const at = m.index
    const token = m[0]
    literal += text.slice(i, at)
    i = at + token.length
    if (m[1] !== undefined) {
      literal += m[1]
      continue
    }
    if (token.startsWith("[")) {
      link(m[2]!, m[3]!)
      continue
    }
    if (token.startsWith("http")) {
      const url = token.replace(/[.,;:!?]+$/, "")
      link(url, url)
      i = at + url.length
      continue
    }
    const from = at + token.length
    let end = -1
    if (token === "`") end = text.indexOf("`", from)
    else if (flanks(token, text[at - 1], text[from]).opens) {
      for (let j = text.indexOf(token, from); j >= 0; j = text.indexOf(token, j + 1)) {
        if (j > from && flanks(token, text[j - 1], text[j + token.length]).closes) {
          end = j
          break
        }
      }
    }
    if (end <= from) {
      literal += token
      continue
    }
    flush()
    const style: Style =
      token === "`" ? { ...base, ...CODE_SPAN } : token === "*" ? { ...base, italic: true } : { ...base, fg: "strong", bold: true }
    spans.push(span(text.slice(from, end), style))
    i = end + token.length
  }
  literal += text.slice(i)
  flush()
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
    const style: Style = first === "+" ? { fg: "add_fg" } : first === "-" ? { fg: "del_fg" } : first === "@" ? { fg: "t3" } : PLAIN_CODE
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
    const next = chars[i + 1]
    if (
      (c === "/" && next === "/") ||
      (HASH_COMMENTS.has(lang) && c === "#") ||
      (DASH_COMMENTS.has(lang) && c === "-" && next === "-")
    ) {
      flush(undefined)
      // The rest of the line is copied only here, once: copying it for every
      // character made long lines quadratic.
      spans.push(span(chars.slice(i).join(""), COMMENT))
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
