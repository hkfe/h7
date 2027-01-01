// The inside of a Markdown paragraph, heading or table cell: emphasis,
// `code`, links and line ends. Emphasis follows CommonMark's flanking
// rules, so globs, `**kwargs`, `snake__case` and `a * b` stay as written.
//
// Links are where an answer could do harm, so they are made here and
// nowhere else: only http, https and mailto become one, and one whose text
// reads as some other address is followed by its real one.

import { straight } from "./unseen"

export type Inline =
  | { kind: "text"; text: string }
  | { kind: "code"; text: string }
  | { kind: "strong" | "em" | "del"; children: Inline[] }
  /** `url` is http, https or mailto; any other address is text. */
  | { kind: "link"; url: string; children: Inline[] }
  | { kind: "break" }

/** Emphasis in emphasis past this is dropped, its text kept: drawing goes down one call a level. */
const MAX_DEPTH = 12
/** As long as an address may be; the longest that browsers take in practice. */
const MAX_URL = 2048

/** A run of `*`, `_` or `~~` that may still become emphasis. */
interface Delim {
  kind: "delim"
  ch: string
  /** Characters not used yet, and how many there were. */
  left: number
  size: number
  opens: boolean
  closes: boolean
}
type Item = Inline | Delim

/** An open `[` or `![`: where it stands in the items. */
interface Bracket {
  at: number
  image: boolean
  /** Not one that may become a link: a link was made inside it. */
  dead: boolean
}

const blank = (c: string) => c === "" || /\s/u.test(c)
const punct = (c: string) => /[\p{P}\p{S}]/u.test(c)
const ESCAPABLE = /[!-/:-@[-`{-~]/
const ENTITY = /&(?:#(\d{1,7})|#[xX]([\da-fA-F]{1,6})|(amp|lt|gt|quot|apos|nbsp|mdash|ndash|hellip|rarr|larr|copy));/y
const NAMED: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: "\u00a0",
  mdash: "—",
  ndash: "–",
  hellip: "…",
  rarr: "→",
  larr: "←",
  copy: "©",
}
const BARE = /https?:\/\/[^\s<>"`]+/iy
const ANGLED = /<(https?:\/\/[^\s<>]+|(?:mailto:)?[^\s<>@:]+@[^\s<>@]+)>/iy
/** What is plain text for sure, taken in one piece. */
const PLAIN = /[^\\`*_~[\]!&<\nhH]+/y

/**
 * `text` in pieces. `open` is for text still being written: a `**`, `~~`,
 * code span or link that has not ended yet is drawn as if it had, so its
 * marks do not flash by.
 */
export function inline(text: string, open = false): Inline[] {
  if (open) text = text.slice(0, withoutMarks(text))
  const items: Item[] = []
  const brackets: Bracket[] = []
  /** Lengths of backtick runs that nothing further on closes. */
  const unclosed = new Set<number>()
  let words = ""
  const flush = () => {
    if (words) items.push({ kind: "text", text: words })
    words = ""
  }
  const add = (item: Item) => {
    flush()
    items.push(item)
  }
  let i = 0
  while (i < text.length) {
    PLAIN.lastIndex = i
    const some = PLAIN.exec(text)
    if (some) {
      words += some[0]
      i += some[0].length
      if (i >= text.length) break
    }
    const c = text[i]!
    if (c === "\n") {
      // Every line end stays one, as in the TUI: raw HTML and the lines of a poem keep their shape.
      words = words.trimEnd()
      add({ kind: "break" })
      i++
    } else if (c === "\\") {
      const next = text[i + 1]
      if (next !== undefined && ESCAPABLE.test(next)) {
        words += next
        i += 2
      } else {
        // Before a line end it is a hard break; every line end is one anyway.
        if (next !== "\n") words += c
        i++
      }
    } else if (c === "`") {
      const size = runLength(text, i)
      const from = i + size
      const end = unclosed.has(size) ? -1 : closingTicks(text, from, size)
      if (end < 0) unclosed.add(size)
      if (end >= 0 || (open && from < text.length)) {
        add({ kind: "code", text: codeText(text.slice(from, end < 0 ? text.length : end)) })
        i = end < 0 ? text.length : end + size
      } else {
        words += text.slice(i, from)
        i = from
      }
    } else if (c === "*" || c === "_" || c === "~") {
      const size = runLength(text, i)
      const before = charBefore(text, i)
      const after = charAt(text, i + size)
      // One `~` is "about" far more often than it is struck text.
      if (c === "~" && size !== 2) words += text.slice(i, i + size)
      else add({ kind: "delim", ch: c, left: size, size, ...flanks(c, before, after) })
      i += size
    } else if (c === "[" || (c === "!" && text[i + 1] === "[")) {
      const mark = c === "!" ? "![" : "["
      flush()
      brackets.push({ at: items.length, image: c === "!", dead: false })
      items.push({ kind: "text", text: mark })
      i += mark.length
    } else if (c === "]") {
      const bracket = brackets.pop()
      const to = bracket && !bracket.dead && text[i + 1] === "(" ? target(text, i + 2, open) : undefined
      if (!bracket || !to) {
        words += c
        i++
        continue
      }
      flush()
      const label = pieces(items.splice(bracket.at).slice(1), false)
      items.push(...linked(label, to.url, bracket.image))
      i = to.end
      // A link holds no other link; an image may be in one.
      if (!bracket.image) for (const outer of brackets) if (!outer.image) outer.dead = true
    } else if (c === "&") {
      ENTITY.lastIndex = i
      const m = ENTITY.exec(text)
      words += m ? entity(m) : c
      i += m ? m[0].length : 1
    } else if (c === "<") {
      ANGLED.lastIndex = i
      const m = ANGLED.exec(text)
      const url = m && safeUrl(/^(?:https?:|mailto:)/i.test(m[1]!) ? m[1]! : `mailto:${m[1]}`)
      if (m && url) {
        flush()
        items.push(...linked([{ kind: "text", text: m[1]! }], url, false))
        i += m[0].length
      } else {
        words += c
        i++
      }
    } else {
      BARE.lastIndex = i
      const m = (c === "h" || c === "H") && !/[\p{L}\p{N}_]/u.test(charBefore(text, i)) ? BARE.exec(text) : null
      // In a label it ends where the label does.
      const written = m && withoutTail(brackets.length > 0 ? m[0].split("](", 1)[0]! : m[0])
      const url = written && safeUrl(written)
      if (url) {
        flush()
        items.push(...linked([{ kind: "text", text: written }], url, false))
        i += written.length
      } else if (written && written.length > MAX_URL) {
        // Text, all of it: a try from each `https://` inside would read to its end again.
        words += written
        i += written.length
      } else {
        words += c
        i++
      }
    }
  }
  // A cell or a line ends without its spaces.
  if (!open) words = words.trimEnd()
  flush()
  return joinedLinks(pieces(items, open))
}

/** Where `text` ends without the marks at its end, which may be half of what is being written. */
function withoutMarks(text: string): number {
  let end = text.length
  while (end > 0 && "*_`~".includes(text[end - 1]!)) end--
  if (end < text.length && text[end - 1] === "\\") end--
  return end
}

function runLength(text: string, at: number): number {
  let end = at + 1
  while (text[end] === text[at]) end++
  return end - at
}

/** Where the next run of exactly `size` backticks starts, or -1. */
function closingTicks(text: string, from: number, size: number): number {
  for (let at = text.indexOf("`", from); at >= 0; ) {
    const n = runLength(text, at)
    if (n === size) return at
    at = text.indexOf("`", at + n)
  }
  return -1
}

/** A code span's text: one space at each end is only there to hold a backtick. */
function codeText(text: string): string {
  text = text.replaceAll("\n", " ")
  return text.length > 2 && text.startsWith(" ") && text.endsWith(" ") && text.trim() ? text.slice(1, -1) : text
}

const charAt = (text: string, at: number) => (at < text.length ? String.fromCodePoint(text.codePointAt(at)!) : "")

function charBefore(text: string, at: number): string {
  if (at === 0) return ""
  const c = text.charCodeAt(at - 1)
  return c >= 0xdc00 && c <= 0xdfff && at > 1 ? charAt(text, at - 2) : text[at - 1]!
}

/** Whether a run may open or close: it must touch the text it wraps, and `_` does neither inside a word. */
function flanks(ch: string, before: string, after: string): { opens: boolean; closes: boolean } {
  const left = !blank(after) && (!punct(after) || blank(before) || punct(before))
  const right = !blank(before) && (!punct(before) || blank(after) || punct(after))
  if (ch !== "_") return { opens: left, closes: right }
  return { opens: left && (!right || punct(before)), closes: right && (!left || punct(after)) }
}

function entity(m: RegExpExecArray): string {
  if (m[3]) return NAMED[m[3]]!
  const code = m[1] ? parseInt(m[1], 10) : parseInt(m[2]!, 16)
  return code === 0 || code > 0x10ffff || (code >= 0xd800 && code <= 0xdfff) ? "\ufffd" : straight(String.fromCodePoint(code))
}

/** Pairs the runs left in `items` and joins neighbouring text. */
function pieces(items: Item[], open: boolean): Inline[] {
  let out: Item[] = []
  /** Runs in `out` that may open, by where they stand. */
  const openers: number[] = []
  const wrap = (from: number, size: number, ch: string) => {
    const children = joined(out.splice(from))
    const kind = ch === "~" ? "del" : size === 2 ? "strong" : "em"
    if (children.length === 0) return
    if (depth(children) >= MAX_DEPTH) out.push(...children)
    else out.push({ kind, children })
  }
  for (const item of items) {
    if (item.kind !== "delim") {
      out.push(item)
      continue
    }
    // Copied: a link's label may be read once and then again in another.
    const run = { ...item }
    while (run.closes && run.left > 0) {
      let k = openers.length - 1
      while (k >= 0 && !pairs(out[openers[k]!] as Delim, run)) k--
      if (k < 0) break
      const at = openers[k]!
      const opener = out[at] as Delim
      const size = opener.left >= 2 && run.left >= 2 ? 2 : 1
      openers.length = k + 1
      wrap(at + 1, size, run.ch)
      opener.left -= size
      run.left -= size
      if (opener.left === 0) {
        out.splice(at, 1)
        openers.pop()
      }
    }
    if (run.left === 0) continue
    if (run.opens) openers.push(out.length)
    out.push(run)
  }
  if (open) {
    // A lone `*` is left alone: it is a glob or a product as often as not.
    for (const at of openers.reverse()) {
      const run = out[at] as Delim
      if (run.left !== 2) continue
      wrap(at + 1, 2, run.ch)
      out.splice(at, 1)
    }
  }
  return joined(out)
}

function pairs(opener: Delim, closer: Delim): boolean {
  if (opener.ch !== closer.ch) return false
  // CommonMark's rule of three, for `**a*b**` and the like.
  if (!opener.closes && !closer.opens) return true
  return (opener.size + closer.size) % 3 !== 0 || (opener.size % 3 === 0 && closer.size % 3 === 0)
}

/** `items` with its unused runs as text, and text beside text made one. */
function joined(items: Item[]): Inline[] {
  const out: Inline[] = []
  let words = ""
  const flush = () => {
    if (words) out.push({ kind: "text", text: words })
    words = ""
  }
  for (const item of items) {
    if (item.kind === "text") words += item.text
    else if (item.kind === "delim") words += item.ch.repeat(item.left)
    else {
      flush()
      out.push(item)
    }
  }
  flush()
  return out
}

function depth(items: Inline[]): number {
  let most = 0
  for (const item of items) if ("children" in item) most = Math.max(most, 1 + depth(item.children))
  return most
}

/**
 * A link's `(address "title")`, read from after its `(`. The title is
 * dropped. While the text is `open`, an address still being written is an
 * empty one.
 */
function target(text: string, at: number, open: boolean): { url: string; end: number } | undefined {
  const spaces = () => {
    while (at < text.length && blank(text[at]!)) at++
  }
  const unfinished = () => (open && at >= text.length ? { url: "", end: at } : undefined)
  spaces()
  let url = ""
  const angled = text[at] === "<"
  if (angled) at++
  let nested = 0
  for (; at < text.length; at++) {
    const c = text[at]!
    if (c === "\\" && ESCAPABLE.test(text[at + 1] ?? "")) {
      url += text[++at]!
      continue
    }
    if (angled ? c === ">" || c === "\n" || c === "<" : blank(c)) break
    // As CommonMark has it: no more than 32 in each other, or many open ones would each read to the end.
    if (!angled && c === "(" && ++nested > 32) return
    if (!angled && c === ")" && nested-- === 0) break
    if (c === "&") {
      ENTITY.lastIndex = at
      const m = ENTITY.exec(text)
      if (m) {
        url += entity(m)
        at += m[0].length - 1
        continue
      }
    }
    url += c
  }
  if (angled) {
    if (text[at] !== ">") return unfinished()
    at++
  }
  spaces()
  const quote = text[at]
  if (quote === '"' || quote === "'") {
    at = text.indexOf(quote, at + 1)
    if (at < 0) at = text.length
    else at++
    spaces()
  }
  if (text[at] !== ")") return unfinished()
  return { url, end: at + 1 }
}

/** A `[label](address)` or an image: a link, or text where the address may not be one. */
function linked(label: Inline[], written: string, image: boolean): Inline[] {
  const text = plain(label)
  const url = safeUrl(written)
  if (!url) {
    // A file, mostly: `[app.ts](src/app.ts)`. Its address is shown when it says more.
    if (image) return [{ kind: "text", text: text || written }]
    if (!written || written === text) return label
    return [...label, { kind: "text", text: ` (${written})` }]
  }
  // Images are never loaded: one is a link to it, named by its alt text.
  const children: Inline[] =
    image || TURNS.test(text) ? [{ kind: "text", text: text.replace(ALL_TURNS, "") || url }] : withoutLinks(label)
  if (!plain(children).trim()) children.push({ kind: "text", text: url })
  else if (misleads(text, url)) children.push({ kind: "text", text: ` (${url})` })
  return [{ kind: "link", url, children }]
}

/**
 * `items`, where links with nothing between them read as one, and so does
 * the text right beside a link: `[github.](https://evil.example/)[com](..)`
 * is one address to the eye. A link in such a word is followed by its own
 * address when the whole word reads as another.
 */
function joinedLinks(items: Inline[]): Inline[] {
  type Link = Extract<Inline, { kind: "link" }>
  let word = ""
  let links = new Set<Link>()
  /** Text of no link, or of a second one, is in the word. */
  let mixed = false
  const end = () => {
    if (word === "") return
    for (const link of mixed ? links : []) {
      const said = plain(link.children)
      const real = ` (${link.url})`
      if (said.endsWith(real) || (/^https?:\/\//i.test(said) && !misleads(said, link.url))) continue
      if (misleads(withoutTail(word), link.url)) link.children.push({ kind: "text", text: real })
    }
    word = ""
    links = new Set()
    mixed = false
  }
  const read = (list: Inline[], link: Link | undefined) => {
    // A copy: `end` may add to the list being read.
    for (const item of [...list]) {
      if (item.kind === "break") end()
      else if ("children" in item) read(item.children, item.kind === "link" ? item : link)
      else {
        const parts = item.text.split(/\s+/)
        parts.forEach((part, i) => {
          if (i > 0) end()
          if (part === "") return
          mixed ||= link === undefined || links.size > (links.has(link) ? 1 : 0)
          if (link) links.add(link)
          word += part
        })
      }
    }
  }
  if (!hasLink(items)) return items
  read(items, undefined)
  end()
  return items
}

const hasLink = (items: Inline[]): boolean => items.some((item) => item.kind === "link" || ("children" in item && hasLink(item.children)))

/** The images in a link's label become their names: it is one link. */
function withoutLinks(items: Inline[]): Inline[] {
  return items.flatMap((item): Inline[] => {
    if (item.kind === "link") return withoutLinks(item.children)
    if ("children" in item) return [{ ...item, children: withoutLinks(item.children) }]
    return [item]
  })
}

/** What `items` read as. */
export function plain(items: Inline[]): string {
  let out = ""
  for (const item of items) out += "children" in item ? plain(item.children) : item.kind === "break" ? "\n" : item.text
  return out
}

/** `written` as an address the page may open, spelled as a browser would read it, or none. */
export function safeUrl(written: string): string | undefined {
  if (written.length > MAX_URL || !/^(?:https?:\/\/|mailto:)[^\s\p{C}]+$/iu.test(written)) return
  let url: URL
  try {
    url = new URL(written)
  } catch {
    return
  }
  // `https://github.com@evil.example/`: nobody means it, and it reads as another site.
  if (url.username || url.password) return
  const href = encoded(url.href)
  return href.length > MAX_URL ? undefined : href
}

/** `address` without the characters no address may have: a browser leaves some as they are, and the Rust core refuses them. */
const encoded = (address: string) => address.replace(/["<>\\^`{|}]/g, encodeURIComponent)

/** Characters that turn the order of text around: with one, a label reads as something it is not. */
const TURNS = /[\u200e\u200f\u061c\u202a-\u202e\u2066-\u2069]+/u
const ALL_TURNS = new RegExp(TURNS.source, "gu")
/** What reads as a host. The dots are all those a browser takes for one. */
const HOST = /[\p{L}\p{N}-][.。．｡․﹒]\p{L}[\p{L}\p{N}-]*[\p{L}\p{N}]|^\d+\.\d+\.\d+\.\d+/u
/** Endings of files that are no country's or company's: `package.json` is not an address. */
const FILE = /\.(?:[cm]?[jt]sx?|json|jsonl|ya?ml|toml|lock|txt|html?|css|xml|svg|png|jpe?g|csv|log|go|java|cpp|rb|swift)$/i

/** Whether a link's text reads as an address that is not the one it opens. */
function misleads(text: string, url: string): boolean {
  if (TURNS.test(text)) return true
  // What is not seen could break an address up.
  const seen = text.replace(/[\p{Cf}\p{Default_Ignorable_Code_Point}]/gu, "")
  for (const word of seen.split(/[\s<>()[\]{}"'`,;|]+/)) {
    if (isAddress(word) && !sameAddress(word.replace(/[.:!?…]+$/, ""), url)) return true
  }
  return false
}

function isAddress(word: string): boolean {
  if (word.includes("://")) return true
  const host = word.split(/[/\\?#]/, 1)[0]!
  return HOST.test(host) && !FILE.test(host)
}

function sameAddress(word: string, url: string): boolean {
  const real = new URL(url)
  if (real.protocol === "mailto:") {
    return word.toLowerCase().replace(/^mailto:/, "") === decoded(real.pathname).toLowerCase()
  }
  // Letters of another alphabet that look like these: the address shows it (`xn--`).
  if (/(?:^|\.)xn--/.test(real.host) && !word.toLowerCase().includes("xn--")) return false
  let said: URL
  try {
    said = new URL(/^[a-z][a-z\d+.-]*:\/\//i.test(word) ? word : `https://${word}`)
  } catch {
    return false
  }
  const host = (u: URL) => u.host.replace(/^www\./, "")
  const path = (u: URL) => encoded(u.pathname.replace(/\/$/, "") + u.search)
  return !said.username && host(said) === host(real) && (path(said) === "" || path(said) === path(real))
}

function decoded(text: string): string {
  try {
    return decodeURIComponent(text)
  } catch {
    return text
  }
}

/** A bare address without the punctuation of the sentence it stands in. */
function withoutTail(url: string): string {
  let open = 0
  for (const c of url) open += c === "(" ? 1 : c === ")" ? -1 : 0
  let end = url.length
  for (; end > 0; end--) {
    const c = url[end - 1]!
    if (c === ")" && open < 0) open++
    else if (!".,;:!?'*_~]|".includes(c)) break
  }
  return url.slice(0, end)
}
