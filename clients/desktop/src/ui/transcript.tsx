// A transcript, scrolled: only the blocks near the screen are drawn, and it
// follows the end until the user scrolls up. It fills the room between the
// top bar and the foot, and scrolls itself. Blocks go in a `<For>` by their
// key, a string, so one that grew keeps its elements.
//
// Nobody knows how high a block is before it is drawn, so the empty room
// above the drawn ones is a guess. What the reader looks at is therefore
// kept as a place in a block (`Page.place`), and after each change `settle`
// puts that place back where it was: in the room above, which nobody sees,
// and by scrolling only when that is not enough, as a scroll set from here
// stops the one the user is making.
//
// It runs apart from Solid's effects, where a signal set does not reach the
// page until the effect is over: `settle` draws, measures, and draws again.

import { createEffect, createMemo, createSignal, For, type JSX, on, onCleanup, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { pendingCalls } from "../state/calls"
import { eachFrame } from "../state/pace"
import type { Page, Place } from "../state/page"
import type { Block } from "../view/transcript"
import { clock } from "../view/words"
import { SendingRows } from "./attachments"
import { copied, copySelection, selectedText, textOf, textUnseen } from "./copy"
import { apart, Heights, type Range } from "./heights"
import { withCommand } from "./keys"
import { PlacedLast } from "./plugin_places"
import { showReach } from "./reach"
import { BlockView } from "./rows"
import { NEAR, scrollMeans, stepOf } from "./scroll"
import { read, tick } from "./watch"

export interface TranscriptProps {
  app: App
  /** Never another one: the caller is `keyed`. */
  page: Page
  /** The subagent whose page it is; none for the main chat. */
  agent?: string
  /** Shown above the first block, and scrolled with them. */
  top?: JSX.Element
}

/** Drawn above and below the screen, in screens: enough for one turn of the wheel. */
const MORE = 1
/** The most blocks left drawn between a selection and the screen: with thousands, every step is slow. */
const SELECTION_FAR = 200
/** One for all: a thread and its subagent's page draw in the same frame. */
const frames = eachFrame()
/** Each time it draws it learns heights, which may ask for more blocks. */
const TRIES = 8

export function TranscriptView(props: TranscriptProps) {
  const { app, page } = props
  const transcript = page.transcript
  const heights = new Heights()
  heights.set(transcript.blocks())

  const [blocks, setBlocks] = createSignal<readonly Block[]>(transcript.blocks())
  const [range, setRange] = createSignal<Range>({ first: 0, end: 0 }, { equals: (a, b) => a.first === b.first && a.end === b.end })
  const byKey = createMemo(() => new Map(blocks().map((block) => [block.key, block])))
  const drawn = createMemo(() => {
    const { first, end } = range()
    return blocks()
      .slice(first, end)
      .map((block) => block.key)
  })
  /** The reader is above the end, and whether something came there since. */
  const [away, setAway] = createSignal(false)
  const [fresh, setFresh] = createSignal(false)

  let scroller!: HTMLElement
  /** The part of the window it stands in, above the foot. */
  let main!: HTMLElement
  let column!: HTMLDivElement
  let above!: HTMLDivElement
  let below!: HTMLDivElement
  let rows!: HTMLDivElement
  const elements = new Map<string, HTMLElement>()

  let gone = false
  let following = page.place.at === "end"
  /** Where it was scrolled when last looked at: less now means the user went up. */
  let last = 0
  /** How high the screen was then: when a card takes room from it the browser scrolls, not the user. */
  let screen = 0
  let width = 0
  /** The room on each side of the column. */
  let beside = 0
  /**
   * The first and last block of the user's selection: they and all between
   * stay drawn, or it would be lost. `all`: ctrl+a. That is the whole chat,
   * drawn or not: what is drawn shows as selected, and a copy is made from
   * the data.
   */
  let selected: { from: string; to: string; all?: boolean } | undefined
  /** The block a click left the caret in: it stays drawn too, as shift+click selects from there. It stops no following. */
  let caret: string | undefined
  /** The selection stopped the following, and the user has not scrolled since. */
  let held = false
  /** Where the block of `page.place` was, should it be gone from the chat. */
  let index = page.place.at === "block" ? (page.place.index ?? 0) : 0

  const toGo = () => scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop
  const atEnd = () => toGo() <= NEAR
  const screenTop = () => scroller.getBoundingClientRect().top + scroller.clientTop

  function setPlace(place: Place) {
    following = place.at === "end"
    page.place = place
    if (following) setFresh(false)
  }

  /** The place at the top of the screen now. */
  function placeNow(): Place {
    if (heights.count === 0) return { at: "end" }
    const top = screenTop()
    const { first, end } = range()
    for (let i = first; i < end; i++) {
      const key = heights.key(i)
      const box = elements.get(key)?.getBoundingClientRect()
      if (!box || box.bottom <= top) continue
      // Nothing is drawn there yet: the user dragged the scroll bar far.
      if (i === first && first > 0 && box.top > top) break
      return { at: "block", key, offset: top - box.top, index: i }
    }
    const y = top - above.getBoundingClientRect().top
    const i = heights.find(y)
    return { at: "block", key: heights.key(i), offset: y - heights.top(i), index: i }
  }

  /** Stops the following where the reader is now. */
  function stay() {
    if (following) setPlace(placeNow())
  }

  /** The blocks to draw for the place kept. */
  function near(): Range {
    const screen = scroller.clientHeight
    if (following || page.place.at !== "block") return heights.range(heights.total, screen, screen * MORE)
    const at = heights.at(page.place.key)
    index = at ?? Math.min(index, heights.count - 1)
    // It is no longer in the chat: stay with what took its place.
    if (at === undefined) page.place = { at: "block", key: heights.key(index), offset: 0, index }
    return heights.range(heights.top(index) + page.place.offset, screen, screen * MORE, index)
  }

  /** Those of the user's selection, or the caret's; none for all of the chat, which need not be drawn. */
  function chosen(): Range | undefined {
    if (selected?.all) return undefined
    const { from: a, to: b } = selected ?? { from: caret, to: caret }
    const from = a === undefined ? undefined : heights.at(a)
    const to = b === undefined ? undefined : heights.at(b)
    return from === undefined || to === undefined ? undefined : { first: from, end: to + 1 }
  }

  /** All that must be drawn, and what lies between. */
  function wanted(): Range {
    const [a, b] = [near(), chosen()]
    return b ? { first: Math.min(a.first, b.first), end: Math.max(a.end, b.end) } : a
  }

  /** Lets go of a selection the reader left far behind. */
  function letGo() {
    const range = chosen()
    if (!range || apart(range, near()) <= SELECTION_FAR) return
    caret = undefined
    if (!selected) return
    selected = undefined
    held = false
    getSelection()?.removeAllRanges()
  }

  /** Draws `next`, the empty room around it too. */
  function draw(next: Range) {
    const focused = document.activeElement
    const inside = focused !== null && column.contains(focused)
    setRange(next)
    // The row with the focus went off the screen: the keys go on scrolling.
    if (inside && !focused.isConnected) scroller.focus({ preventScroll: true })
    below.style.height = `${Math.max(0, heights.total - heights.top(next.end))}px`
  }

  /** Reads how high the drawn blocks are, with the room between them; true when one was not as thought. */
  function measure(): boolean {
    const boxes = drawn().map((key) => ({ key, box: elements.get(key)!.getBoundingClientRect() }))
    let news = false
    let gap = 0
    boxes.forEach(({ key, box }, i) => {
      const next = boxes[i + 1]?.box
      if (next) gap = next.top - box.bottom
      if (heights.measure(key, box.height + gap)) news = true
    })
    return news
  }

  /** Draws what belongs on the screen and puts the reader's place back where it was. */
  function settle() {
    if (gone) return
    if (scroller.clientHeight === 0) return
    if (column.clientWidth !== width) {
      width = column.clientWidth
      heights.forget()
    }
    // The foot keeps in line with the column.
    const side = (scroller.offsetWidth - column.offsetWidth) / 2
    if (side !== beside) main.style.setProperty("--beside", `${(beside = side)}px`)
    if (heights.count === 0) {
      draw({ first: 0, end: 0 })
      return setAway(false)
    }
    letGo()
    let room = above.offsetHeight
    for (let i = 0; i < TRIES; i++) {
      const next = wanted()
      const was = range()
      // The room above changes by what is thought of the blocks that come or go there.
      if (next.first === 0) room = 0
      else if (next.first !== was.first) room = Math.max(0, was.first === 0 && was.end === 0 ? heights.top(next.first) : room + heights.top(next.first) - heights.top(was.first))
      draw(next)
      above.style.height = `${room}px`
      if (!measure()) break
    }
    if (following) scroller.scrollTop = scroller.scrollHeight
    else room = restore(room)
    // The rows that came are selected too.
    if (selected?.all && range() !== marked) markAll()
    last = scroller.scrollTop
    screen = scroller.clientHeight
    // All of it fits, or the end came up to the reader.
    if (!following && !selected && atEnd()) setPlace({ at: "end" })
    setAway(!atEnd())
  }

  /** Puts `page.place` at the top of the screen; `room`: what is above the drawn blocks. Gives that room as it is after. */
  function restore(room: number): number {
    if (page.place.at !== "block") return room
    const { key, offset } = page.place
    // `near` has it drawn.
    const element = elements.get(key)
    if (!element) return room
    /** How much too low it is. */
    const off = () => element.getBoundingClientRect().top - screenTop() + offset
    const wrong = off()
    if (Math.abs(wrong) < 1) return room
    if (range().first > 0) {
      room = Math.max(0, room - wrong)
      above.style.height = `${room}px`
    }
    const left = off()
    if (Math.abs(left) >= 1) scroller.scrollTop += left
    return room
  }

  let frame = 0
  /** `settle` before the next paint, once for all that came until then. */
  function soon() {
    frame ||= requestAnimationFrame(() => {
      frame = 0
      const now = transcript.blocks()
      if (now !== blocks()) {
        heights.set(now)
        setBlocks(now)
      }
      settle()
    })
  }

  function scrolled() {
    const top = scroller.scrollTop
    // Less than before, and not because the chat got shorter: the user went up.
    const up = top < last - 1 && scroller.clientHeight === screen
    const means = scrollMeans({ left: toGo(), up, following, selected: selected !== undefined })
    if (means === "none") return
    if (Math.abs(top - last) > 1) held = false
    last = top
    if (means === "end") setPlace({ at: "end" })
    else if (means === "place") setPlace(placeNow())
    settle()
  }

  function toEnd() {
    held = false
    setPlace({ at: "end" })
    settle()
  }

  function toStart() {
    if (heights.count === 0) return
    held = false
    setPlace({ at: "block", key: heights.key(0), offset: 0, index: 0 })
    settle()
    // What `props.top` shows is above the first block.
    if (range().first === 0) scroller.scrollTop = 0
  }

  /** Follows the user's selection: the drawn blocks it touches. */
  function selecting() {
    const selection = getSelection()
    const now = selection && !selection.isCollapsed && selection.rangeCount > 0 ? selection.getRangeAt(0) : undefined
    const touched = now?.intersectsNode(column) ? drawn().filter((key) => now.intersectsNode(elements.get(key)!)) : []
    if (selected?.all && touched.length > 0 && isWhole(now!)) return
    if (touched.length > 0) {
      const [from, to] = [touched[0]!, touched.at(-1)!]
      caret = undefined
      selected = { from, to }
      if (following) {
        stay()
        held = true
      }
      return
    }
    const at = selection?.isCollapsed ? selection.anchorNode : null
    caret = at && column.contains(at) ? drawn().find((key) => elements.get(key)!.contains(at)) : undefined
    if (!selected) return
    selected = undefined
    if (held || atEnd()) setPlace({ at: "end" })
    held = false
    soon()
  }

  /** The rows `markAll` selected last. */
  let marked: Range | undefined
  /** Selects what is drawn, so that all of the chat looks selected and the webview copies. */
  function markAll() {
    const selection = getSelection()
    if (!selection) return
    selection.selectAllChildren(column)
    marked = range()
  }

  /** Whether nothing drawn stands before or after the selection. One that the user made smaller is no longer all. */
  function isWhole(now: globalThis.Range): boolean {
    const rest = document.createRange()
    rest.selectNodeContents(column)
    if (rest.compareBoundaryPoints(globalThis.Range.START_TO_START, now) < 0) {
      rest.setEnd(now.startContainer, now.startOffset)
      if (rest.toString().trim() !== "") return false
    }
    rest.selectNodeContents(column)
    if (rest.compareBoundaryPoints(globalThis.Range.END_TO_END, now) <= 0) return true
    rest.setStart(now.endContainer, now.endOffset)
    return rest.toString().trim() === ""
  }

  function selectAll() {
    if (heights.count === 0) return
    // A selection before this one may have stopped the following already.
    held ||= following
    stay()
    selected = { from: heights.key(0), to: heights.key(heights.count - 1), all: true }
    marked = undefined
    settle()
  }

  /** What the rows say beside the transcript. */
  const around = () => ({ agents: app.session.agents, asked: pendingCalls(app.session.cards, transcript, props.agent) })

  /** All of the chat as it would copy, were all of it drawn; with what stands over and under the blocks. */
  function wholeText(): string {
    return Array.from(column.children, (part) => (part === rows ? textOf(transcript.blocks(), page, around()) : copied(part)))
      .filter((text) => text !== "")
      .join("\n\n")
  }

  function copy(event: ClipboardEvent & { currentTarget: Element }) {
    if (!selected?.all || !event.clipboardData) return copySelection(event)
    event.clipboardData.setData("text/plain", wholeText())
    event.preventDefault()
  }

  /** `by` pixels down. The scroll is taken in at once: words that came before its event would put the end back. */
  function scrollBy(by: number) {
    scroller.scrollTop += by
    scrolled()
  }

  function key(event: KeyboardEvent) {
    if (event.altKey || event.shiftKey) return
    if (withCommand(event, "a")) selectAll()
    else if (event.key === "End" || (event.metaKey && event.key === "ArrowDown")) toEnd()
    else if (event.key === "Home" || (event.metaKey && event.key === "ArrowUp")) toStart()
    else return
    event.preventDefault()
  }

  app.session.pace = frames

  // Before any row is made, so these hear a change before the rows do.
  /** A row opens or closes: it stays under the pointer, and what is below it moves. */
  onCleanup(
    page.watch.on(() => {
      stay()
      soon()
    }),
  )
  let tail: { key: string; items: number } | undefined
  /** Stops hearing the last item. */
  let deaf = () => {}
  /** Something new came at the end, not only a batch that folded. */
  function grown() {
    const block = transcript.blocks().at(-1)
    const item = block?.items.at(-1)
    if (tail && block && (block.key !== tail.key || block.items.length > tail.items) && !following) setFresh(true)
    tail = block && { key: block.key, items: block.items.length }
    deaf()
    deaf = item ? item.watch.on(() => !following && setFresh(true)) : () => {}
  }
  grown()
  onCleanup(
    transcript.watch.on(() => {
      grown()
      soon()
    }),
  )
  onCleanup(() => deaf())

  // It runs after layout and before paint, so a row that grew is never seen out of place.
  const sizes = new ResizeObserver(() => settle())

  onMount(() => {
    main = scroller.parentElement!
    // The browser's own way of keeping the place would move it a second time.
    scroller.style.setProperty("overflow-anchor", "none")
    sizes.observe(scroller)
    document.addEventListener("selectionchange", selecting)
    // After Solid's effects (see above), and still before the first paint.
    queueMicrotask(() => {
      // The page it replaced may have had the focus: the keys go on scrolling. Whoever has it now keeps it.
      if (!gone && (!document.activeElement || document.activeElement === document.body)) scroller.focus({ preventScroll: true })
      settle()
    })
  })
  onCleanup(
    showReach({
      scroll(how) {
        if (how === "start") toStart()
        else if (how === "end") toEnd()
        else scrollBy(stepOf(how, scroller.clientHeight))
      },
      focus: () => scroller.focus({ preventScroll: true }),
      selectAll,
      selected: () => (selected?.all ? wholeText() : selectedText(column)),
      unseen: () => selected?.all === true && textUnseen(transcript.blocks(), page, around()),
    }),
  )
  onCleanup(() => {
    gone = true
    main?.style.removeProperty("--beside")
    cancelAnimationFrame(frame)
    sizes.disconnect()
    document.removeEventListener("selectionchange", selecting)
  })

  const cards = read(app.session.watch, () => app.session.cards)
  const rev = tick(transcript.watch)
  const asked = createMemo(() => (rev(), pendingCalls(cards(), transcript, props.agent)))

  const turn = read(app.session.watch, () => app.session.turn)
  const worked = () => (props.agent === undefined && turn().started === undefined ? turn().worked : undefined)
  // Its line is no block, whose size `sizes` watches: without this the end would be under the foot.
  createEffect(on(worked, soon, { defer: true }))

  return (
    <section class="transcript" ref={scroller} tabindex="0" aria-label={props.agent === undefined ? "Chat" : "The subagent's chat"} onScroll={scrolled} onKeyDown={key} onCopy={copy}>
      <div class="column" ref={column}>
        {props.top}
        <div ref={above} aria-hidden="true" />
        <div class="blocks" ref={rows} role="feed" aria-label="Messages">
          <For each={drawn()}>
            {(key) => {
              // The last one known: while it goes it may be read once more.
              const block = createMemo<Block>((was) => byKey().get(key) ?? was!)
              return (
                <article
                  class="block-place"
                  aria-posinset={(heights.at(key) ?? 0) + 1}
                  aria-setsize={blocks().length}
                  ref={(element) => {
                    elements.set(key, element)
                    sizes.observe(element)
                    onCleanup(() => {
                      sizes.unobserve(element)
                      if (elements.get(key) === element) elements.delete(key)
                    })
                  }}
                >
                  <BlockView app={app} page={page} block={block()} asked={asked()} />
                </article>
              )
            }}
          </For>
        </div>
        <div ref={below} aria-hidden="true" />
        <Show when={worked()}>{(ms) => <p class="worked">{`Worked for ${clock(ms())}`}</p>}</Show>
        {/* Watched as the blocks are: a message that comes or goes here moves the end. */}
        <Show when={props.agent === undefined}>
          <div class="on-the-way" ref={(element) => sizes.observe(element)}>
            <PlacedLast app={app} of={transcript} />
            {/* Once Solid's effects are over (see above). */}
            <SendingRows app={app} sent={() => queueMicrotask(() => !gone && toEnd())} />
          </div>
        </Show>
      </div>
      <Show when={away()}>
        <div class="below" data-copy="none">
          <button type="button" data-fresh={fresh()} onClick={toEnd}>
            {fresh() ? "New below" : "To the end"}
          </button>
        </div>
      </Show>
    </section>
  )
}
