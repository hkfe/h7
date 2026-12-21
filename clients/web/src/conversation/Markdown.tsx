// Markdown as the page draws it. marked's lexer reads the text (GFM:
// tables, task lists, strikethrough); the tokens are drawn here as DOM
// nodes, never as an HTML string, so nothing in a reply becomes markup:
// raw HTML shows as text, links open only for http(s) and mailto, and
// images are not loaded (the page loads nothing from elsewhere).
// marked hands text back escaped for HTML (`&` as `&amp;`, `&#38;` too)
// with named references left as written; `decode` turns all of them into
// their characters, as CommonMark reads them, since the text goes into the
// page as text and would otherwise show `&amp;`.
//
// While a reply streams the text is read again on each delta; blocks
// whose source did not change keep their nodes, so only the last block
// redraws and a selection or an open code block stays put.

import { lexer, type Token, type Tokens } from "marked"
import { createMemo, createSignal, For, type JSX, Show, untrack } from "solid-js"

const SAFE_LINK = /^(https?:|mailto:)/i

/** `href` when it is safe to follow, else undefined. */
export function safeHref(href: string): string | undefined {
  const trimmed = href.trim()
  return SAFE_LINK.test(trimmed) ? trimmed : undefined
}

const ENTITY = /&(?:#(\d{1,7})|#[xX]([0-9a-fA-F]{1,6})|([A-Za-z][A-Za-z0-9]{1,31}));/g

let decoder: HTMLTextAreaElement | undefined

/** A code point as a character; U+FFFD for one no text may hold, as CommonMark says. */
function codePoint(n: number): string {
  return n === 0 || n > 0x10ffff || (n >= 0xd800 && n <= 0xdfff) ? "\ufffd" : String.fromCodePoint(n)
}

/** `text` with its character references (`&amp;`, `&#38;`, `&copy;`) as their characters; unknown names stay as written. */
export function decode(text: string): string {
  if (!text.includes("&")) return text
  return text.replace(ENTITY, (whole, dec: string | undefined, hex: string | undefined, name: string | undefined) => {
    if (dec !== undefined) return codePoint(Number.parseInt(dec, 10))
    if (hex !== undefined) return codePoint(Number.parseInt(hex, 16))
    // A name alone (letters and digits, nothing that could be markup) goes
    // through the browser's own table; it is read as text, never drawn.
    decoder ??= document.createElement("textarea")
    decoder.innerHTML = `&${name};`
    const out = decoder.value
    // Not a name the browser knows whole: it read a legacy prefix (`&not` of
    // `&notaname;`) and left the rest, `;` included, as it was.
    return out === whole || (out.endsWith(";") && name !== "semi") ? whole : out
  })
}

function lex(text: string): Token[] {
  try {
    return lexer(text, { gfm: true })
  } catch {
    return [{ type: "paragraph", raw: text, text, tokens: [{ type: "text", raw: text, text }] } as Tokens.Paragraph]
  }
}

export function Markdown(props: { text: string; class?: string }) {
  const blocks = createMemo(() => lex(props.text))
  const raws = createMemo(() => blocks().map((t) => t.raw))
  return (
    <div class={props.class ? `md ${props.class}` : "md"}>
      <For each={raws()}>{(_raw, i) => untrack(() => block(blocks()[i()]!))}</For>
    </div>
  )
}

function inline(tokens: Token[] | undefined): JSX.Element {
  return <>{(tokens ?? []).map(inlineOne)}</>
}

function inlineOne(token: Token): JSX.Element {
  const t = token as Tokens.Generic
  switch (t.type) {
    case "text":
      return t.tokens ? inline(t.tokens) : decode(t.text as string)
    case "escape":
      return decode(t.text as string)
    case "strong":
      return <strong>{inline(t.tokens)}</strong>
    case "em":
      return <em>{inline(t.tokens)}</em>
    case "del":
      return <del>{inline(t.tokens)}</del>
    case "codespan":
      return <code>{t.text as string}</code>
    case "br":
      return <br />
    case "link": {
      const href = safeHref(decode(t.href as string))
      if (!href) return <span class="md-link-off">{inline(t.tokens)}</span>
      return (
        <a href={href} target="_blank" rel="noopener noreferrer" title={t.title ? decode(t.title as string) : href}>
          {inline(t.tokens)}
        </a>
      )
    }
    case "image":
      // Not loaded: its words, and the link when it has a safe one.
      return safeHref(decode(t.href as string)) ? (
        <a href={safeHref(decode(t.href as string))} target="_blank" rel="noopener noreferrer">
          {decode(t.text as string) || "image"}
        </a>
      ) : (
        decode(t.text as string)
      )
    case "checkbox":
      return <input type="checkbox" checked={t.checked as boolean} disabled aria-label={t.checked ? "done" : "not done"} />
    case "html":
      return t.raw
    default:
      return t.raw
  }
}

function block(token: Token): JSX.Element {
  const t = token as Tokens.Generic
  switch (t.type) {
    case "space":
    case "def":
      return null
    case "paragraph":
      return <p>{inline(t.tokens)}</p>
    case "text":
      return <p>{t.tokens ? inline(t.tokens) : decode(t.text as string)}</p>
    case "heading": {
      // The transcript's headings sit under the page's: # and ## are h3, ### h4, and down.
      const level = Math.min(6, Math.max(3, (t.depth as number) + 1))
      const content = inline(t.tokens)
      switch (level) {
        case 3:
          return <h3>{content}</h3>
        case 4:
          return <h4>{content}</h4>
        case 5:
          return <h5>{content}</h5>
        default:
          return <h6>{content}</h6>
      }
    }
    case "code":
      return <CodeBlock code={(t.text as string) ?? ""} lang={((t.lang as string | undefined) ?? "").split(/\s/)[0] ?? ""} />
    case "blockquote":
      return <blockquote>{(t.tokens ?? []).map(block)}</blockquote>
    case "hr":
      return <hr />
    case "list": {
      const items = (t as Tokens.List).items.map((item) => (
        <li class={item.task ? "md-task" : undefined}>
          {item.loose ? item.tokens.map(block) : item.tokens.map((x) => (x.type === "text" ? inlineOne(x) : x.type === "checkbox" ? inlineOne(x) : block(x)))}
        </li>
      ))
      const start = (t as Tokens.List).start
      return (t as Tokens.List).ordered ? <ol start={start === "" ? undefined : start}>{items}</ol> : <ul>{items}</ul>
    }
    case "table": {
      const table = t as Tokens.Table
      const align = (a: string | null) => (a ? { "text-align": a as "left" | "right" | "center" } : undefined)
      return (
        <div class="md-table">
          <table>
            <thead>
              <tr>
                {table.header.map((cell) => (
                  <th style={align(cell.align)}>{inline(cell.tokens)}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {table.rows.map((row) => (
                <tr>
                  {row.map((cell) => (
                    <td style={align(cell.align)}>{inline(cell.tokens)}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )
    }
    case "html":
      return <p>{t.raw}</p>
    default:
      return <p>{t.raw}</p>
  }
}

/** Writes `text` to the clipboard; false when the page may not. */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    return false
  }
}

/** A fenced block: its language, a copy button, the code. */
export function CodeBlock(props: { code: string; lang?: string }) {
  const [copied, setCopied] = createSignal(false)
  const copy = async () => {
    if (await copyText(props.code)) {
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
    }
  }
  return (
    <figure class="md-code">
      <figcaption>
        <span class="md-lang">{props.lang || "code"}</span>
        <button type="button" class="md-copy" onClick={copy} aria-label="Copy code">
          <Show when={copied()} fallback="Copy">
            Copied
          </Show>
        </button>
      </figcaption>
      <pre>
        <code>{props.code}</code>
      </pre>
    </figure>
  )
}
