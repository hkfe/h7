// A small Markdown renderer, one source line at a time so a streaming
// answer can be shown as it comes: headings, lists, quotes, fenced code
// with light highlighting, `code`, **bold** and *italic*. Anything else is
// shown as written.

import { type Line, type Span, type Style, span } from "./text"

const CODE: Style = { fg: "accent" }
const STRING: Style = { fg: "green" }
const KEYWORD: Style = { fg: "magenta" }
const COMMENT: Style = { dim: true, italic: true }

/** The renderer's state between lines: inside a code fence or not. */
export class Markdown {
  /** The fence's language while inside one. */
  private code: string | undefined

  /** Renders one source line; `undefined` for lines that show nothing (fences). */
  line(raw: string): Line | undefined {
    const trimmed = raw.trimStart()
    if (trimmed.startsWith("```") || trimmed.startsWith("~~~")) {
      this.code = this.code === undefined ? trimmed.replace(/^[`~]+/, "").trim().toLowerCase() : undefined
      return undefined
    }
    return this.code === undefined ? blockLine(raw) : codeLine(raw, this.code)
  }

  clone(): Markdown {
    const copy = new Markdown()
    copy.code = this.code
    return copy
  }
}

/** A whole text, rendered. */
export function render(text: string): Line[] {
  const markdown = new Markdown()
  return text.split("\n").flatMap((raw): Line[] => {
    const line = markdown.line(raw)
    return line ? [line] : []
  })
}

function blockLine(raw: string): Line {
  const trimmed = raw.trimStart()
  const indent = raw.slice(0, raw.length - trimmed.length)
  const heading = /^(#{1,6}) /.exec(trimmed)
  if (heading) return inline(trimmed.slice(heading[1]!.length).trim(), { bold: true })
  if (trimmed.startsWith(">")) {
    return [span("▌ ", { dim: true }), ...inline(trimmed.slice(1).trimStart(), { dim: true, italic: true })]
  }
  const marker = /^([-*+] |\d+\. )/.exec(trimmed)?.[1]
  if (marker) {
    return [span(indent), span(marker, { dim: true }), ...inline(trimmed.slice(marker.length), undefined)]
  }
  return [span(indent), ...inline(trimmed, undefined)]
}

/** Inline `code`, **bold** and *italic* on top of `base`. */
export function inline(text: string, base: Style | undefined): Span[] {
  const spans: Span[] = []
  let rest = text
  while (rest.length > 0) {
    let at = -1
    let marker = ""
    for (const m of ["`", "**", "*"]) {
      const i = rest.indexOf(m)
      if (i !== -1 && (at === -1 || i < at || (i === at && m.length > marker.length))) {
        at = i
        marker = m
      }
    }
    if (at === -1) break
    const after = rest.slice(at + marker.length)
    const end = after.indexOf(marker)
    if (end <= 0) {
      spans.push(span(rest.slice(0, at + marker.length), base))
      rest = after
      continue
    }
    if (at > 0) spans.push(span(rest.slice(0, at), base))
    const style: Style =
      marker === "`" ? { ...base, ...CODE } : marker === "**" ? { ...base, bold: true } : { ...base, italic: true }
    spans.push(span(after.slice(0, end), style))
    rest = after.slice(end + marker.length)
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
  if (lang === "diff") {
    const first = raw[0]
    const style: Style | undefined =
      first === "+" ? { fg: "green" } : first === "-" ? { fg: "red" } : first === "@" ? { dim: true } : undefined
    return [span("  "), span(raw, style)]
  }
  const spans: Span[] = [span("  ")]
  const chars = [...raw]
  let word = ""
  const flush = () => {
    if (word) spans.push(span(word, KEYWORDS.has(word) ? KEYWORD : undefined))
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
      spans.push(span(c))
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
