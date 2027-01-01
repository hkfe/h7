// An answer's Markdown as elements. Text goes in as text, never as HTML.
//
// Everything goes by its place (`<Grow>`), and each element reads only its
// own part: while an answer grows, the elements already there stay, so a
// selection in them does too, and only what is new is made.

import {
  type Accessor,
  createContext,
  createMemo,
  createRoot,
  createSignal,
  For,
  getOwner,
  type JSX,
  onCleanup,
  type Setter,
  Show,
  untrack,
  useContext,
} from "solid-js"

import type { Native } from "../connection/native"
import type { Tells } from "../state/tells"
import { codeLine, type Inline, Markdown, type MdBlock } from "../view/markdown"
import { copyAndTell } from "./copy"
import { CopyButton } from "./marks"
import { scrollsSideways } from "./sideways"

export interface MarkdownProps {
  /** The whole text so far; it grows while the answer streams. */
  text: string
  /** More of it will come: what is half written is drawn as what it will be. */
  open?: boolean
  /** A click on a link; nothing else may leave the page. Without it a link is text: a plugin's address is never opened. */
  openLink?: Native["openLink"]
  /** Says that a code block was copied; without it they have no button. */
  tells?: Tells
}

type OpenLink = ((url: string) => void) | undefined

const Told = createContext<Tells>()

/** Lines of code, or pieces of a text, in an element of their own: a new one is not compared with all before it. */
const GROUP = 64

export function MarkdownView(props: MarkdownProps) {
  const markdown = new Markdown()
  const blocks = createMemo(() => {
    markdown.update(props.text, props.open)
    return markdown.blocks
  })
  // The core refuses a bad address, and the page has nothing to add to that.
  const open = props.openLink
  const openLink: OpenLink = open && ((url) => void open(url).catch(() => {}))
  return (
    <div class="md">
      <Told.Provider value={props.tells}>
        <Blocks blocks={blocks()} openLink={openLink} />
      </Told.Provider>
    </div>
  )
}

/**
 * Solid's `<Index>`, but its list of elements is another one only when it
 * is longer or shorter. `<Index>` gives a new list for every change of an
 * item, and each is compared with the page: a long answer's every word
 * would cost by the whole of it.
 */
function Grow<T>(props: { each: readonly T[]; children: (item: Accessor<T>, index: number) => JSX.Element }): JSX.Element {
  const owner = getOwner()
  const items: { set: Setter<T>; end: () => void }[] = []
  let made: JSX.Element[] = []
  let last: readonly T[] = []
  onCleanup(() => {
    for (const item of items) item.end()
  })
  return createMemo(() => {
    const each = props.each
    return untrack(() => {
      const same = Math.min(items.length, each.length)
      for (let k = 0; k < same; k++) if (each[k] !== last[k]) items[k]!.set(() => each[k]!)
      last = each
      if (each.length === made.length) return made
      for (const item of items.splice(each.length)) item.end()
      made = made.slice(0, each.length)
      for (let k = made.length; k < each.length; k++) {
        createRoot((end) => {
          const [item, set] = createSignal<T>(each[k]!)
          items.push({ set, end })
          made.push(props.children(item, k))
        }, owner)
      }
      return made
    })
  }) as unknown as JSX.Element
}

function Blocks(props: { blocks: readonly MdBlock[]; openLink: OpenLink }) {
  return <Grow each={props.blocks}>{(block) => <Block block={block()} openLink={props.openLink} />}</Grow>
}

type Of<K, T = MdBlock> = Extract<T, { kind: K }>

/**
 * `draw` for `get`'s value, made again only when its kind is another. What
 * it is given keeps to the kind it was made for: the value may already be
 * of the next kind while the old elements go.
 */
function byKind<T extends { kind: string }>(get: Accessor<T>, draw: (kind: T["kind"], now: Accessor<T>) => JSX.Element) {
  const kind = createMemo(() => get().kind)
  return createMemo(() => {
    const made = kind()
    return untrack(() => {
      const now = createMemo<T>((old) => (get().kind === made ? get() : old), get())
      return draw(made, now)
    })
  }) as unknown as JSX.Element
}

function Block(props: { block: MdBlock; openLink: OpenLink }): JSX.Element {
  return byKind(
    () => props.block,
    (kind, now) => {
      switch (kind) {
        case "paragraph": {
          const block = now as Accessor<Of<"paragraph">>
          return (
            <p>
              <Text inline={block().inline} openLink={props.openLink} />
            </p>
          )
        }
        case "heading":
          return <Heading block={(now as Accessor<Of<"heading">>)()} openLink={props.openLink} />
        case "code":
          return <Code block={(now as Accessor<Of<"code">>)()} />
        case "list":
          return <List block={(now as Accessor<Of<"list">>)()} openLink={props.openLink} />
        case "quote":
          return (
            <blockquote>
              <Blocks blocks={(now as Accessor<Of<"quote">>)().blocks} openLink={props.openLink} />
            </blockquote>
          )
        case "table":
          return <Table block={(now as Accessor<Of<"table">>)()} openLink={props.openLink} />
        case "rule":
          return <hr />
      }
    },
  )
}

function Heading(props: { block: Of<"heading">; openLink: OpenLink }) {
  const level = createMemo(() => props.block.level)
  const text = () => <Text inline={props.block.inline} openLink={props.openLink} />
  // An element for each level, written out: the page makes none from a name.
  return createMemo(() => {
    switch (level()) {
      case 1:
        return <h1>{text()}</h1>
      case 2:
        return <h2>{text()}</h2>
      case 3:
        return <h3>{text()}</h3>
      case 4:
        return <h4>{text()}</h4>
      case 5:
        return <h5>{text()}</h5>
      case 6:
        return <h6>{text()}</h6>
    }
  }) as unknown as JSX.Element
}

function List(props: { block: Of<"list">; openLink: OpenLink }) {
  const items = () => (
    <Grow each={props.block.items}>
      {(item, i) => (
        // Its number, also for a copy of only some of them (./copy.ts).
        <li data-n={props.block.ordered ? props.block.start + i : undefined} classList={{ task: item().task !== undefined }} data-done={item().task ? "" : undefined}>
          <Show when={item().task !== undefined}>
            <span class="mark" data-copy="mark" role="img" aria-label={item().task ? "done" : "to do"}>
              {item().task ? "✓" : "□"}
            </span>
          </Show>
          <Blocks blocks={item().blocks} openLink={props.openLink} />
        </li>
      )}
    </Grow>
  )
  return (
    <Show when={props.block.ordered} fallback={<ul>{items()}</ul>}>
      <ol start={props.block.start}>{items()}</ol>
    </Show>
  )
}

function Table(props: { block: Of<"table">; openLink: OpenLink }) {
  let box!: HTMLDivElement
  scrollsSideways(() => box, "Table", () => props.block)
  const align = (column: number) => ({ "text-align": props.block.align[column] ?? "left" })
  return (
    // A wide table scrolls in its own box, not the whole answer.
    <div class="table" ref={box}>
      <table>
        <thead>
          <tr>
            <Grow each={props.block.head}>
              {(cell, column) => (
                <th style={align(column)}>
                  <Text inline={cell()} openLink={props.openLink} />
                </th>
              )}
            </Grow>
          </tr>
        </thead>
        <tbody>
          <Grow each={props.block.rows}>
            {(row) => (
              <tr>
                <Grow each={row()}>
                  {(cell, column) => (
                    <td style={align(column)}>
                      <Text inline={cell()} openLink={props.openLink} />
                    </td>
                  )}
                </Grow>
              </tr>
            )}
          </Grow>
        </tbody>
      </table>
    </div>
  )
}

/** Lines past these are not coloured: a page of a file is read, a dump is not, and each colour is an element. */
const COLOURED_LINES = 2000

/** A block of code that is not in a text (./plugin_ui.tsx). */
export const CodeBlock = (props: { text: string; lang: string; tells?: Tells }) => (
  <Told.Provider value={props.tells}>
    <Code block={{ kind: "code", lang: props.lang, text: props.text }} />
  </Told.Provider>
)

function Code(props: { block: Of<"code"> }) {
  let box!: HTMLPreElement
  scrollsSideways(() => box, "Code", () => props.block)
  const lang = createMemo(() => props.block.lang)
  // Only the last line and what comes after it are cut from the text again;
  // the groups before it stay the same.
  let text = ""
  let groups: string[][] = [[""]]
  const all = createMemo(() => {
    const now = props.block.text
    if (!now.startsWith(text)) {
      text = ""
      groups = [[""]]
    }
    groups = groups.slice()
    let group = groups[groups.length - 1]!.slice()
    groups[groups.length - 1] = group
    const [first, ...more] = now.slice(text.length).split("\n")
    group[group.length - 1] += first!
    for (const line of more) {
      if (group.length === GROUP) groups.push((group = []))
      group.push(line)
    }
    text = now
    return groups
  })
  const tells = useContext(Told)
  const block = (
    <pre class="code-block" ref={box} data-lang={lang() || undefined} data-block="">
      <code>
        <Grow each={all()}>
          {(group, g) => (
            <span>
              <Grow each={group()}>{(line, n) => <CodeLine line={line()} at={g * GROUP + n} lang={lang()} />}</Grow>
            </span>
          )}
        </Grow>
      </code>
    </pre>
  )
  return tells ? (
    <div class="copy-box">
      <CopyButton name="Copy code" copy={() => copyAndTell(tells, props.block.text)} />
      {block}
    </div>
  ) : (
    block
  )
}

function CodeLine(props: { line: string; at: number; lang: string }) {
  return (
    <>
      {props.at > 0 ? "\n" : ""}
      <Show when={props.at < COLOURED_LINES} fallback={props.line}>
        <For each={codeLine(props.line, props.lang)}>
          {(bit) =>
            bit.kind === "plain" ? (
              bit.text
            ) : (
              <span class="code" data-kind={bit.kind}>
                {bit.text}
              </span>
            )
          }
        </For>
      </Show>
    </>
  )
}

function Text(props: { inline: Inline[]; openLink: OpenLink }): JSX.Element {
  // Nearly every text is one group, and that one has no element of its own.
  const groups = createMemo(() => {
    const { inline } = props
    if (inline.length <= GROUP) return [inline]
    return Array.from({ length: Math.ceil(inline.length / GROUP) }, (_, g) => inline.slice(g * GROUP, (g + 1) * GROUP))
  })
  const group = (pieces: Accessor<Inline[]>) => (
    <Grow each={pieces()}>{(piece) => <Piece piece={piece()} openLink={props.openLink} />}</Grow>
  )
  return <Grow each={groups()}>{(pieces, g) => (g === 0 ? group(pieces) : <span>{group(pieces)}</span>)}</Grow>
}

function Piece(props: { piece: Inline; openLink: OpenLink }): JSX.Element {
  return byKind(
    () => props.piece,
    (kind, now) => {
      const text = () => (now() as Of<"text" | "code", Inline>).text
      const inside = () => (
        <Text inline={(now() as Of<"strong" | "em" | "del" | "link", Inline>).children} openLink={props.openLink} />
      )
      switch (kind) {
        case "text":
          return <>{text()}</>
        case "code":
          return <code>{text()}</code>
        case "strong":
          return <strong>{inside()}</strong>
        case "em":
          return <em>{inside()}</em>
        case "del":
          return <del>{inside()}</del>
        case "break":
          return <br />
        case "link": {
          const url = () => (now() as Of<"link", Inline>).url
          const { openLink } = props
          if (!openLink) return <span title={url()}>{inside()}</span>
          // No address on the element: the page could then go there itself
          // (a middle click, a drag). `dir` keeps text around it from
          // turning the order of what it shows.
          return (
            <a
              role="link"
              tabindex="0"
              dir="auto"
              title={url()}
              data-url={url()}
              onClick={() => openLink(url())}
              onKeyDown={(e) => {
                if (e.key !== "Enter") return
                e.preventDefault()
                // Keys of the window mean something else on this row.
                e.stopPropagation()
                openLink(url())
              }}
            >
              {inside()}
            </a>
          )
        }
      }
    },
  )
}
