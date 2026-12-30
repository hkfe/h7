// The rows of a transcript, one component for each kind of item. A row
// listens to its own item (`tick(item.watch)`) and to nothing that changes
// while another streams.
//
// A row that opens is a `div` with a button's role, not a `<button>`: the
// text of a button cannot be selected. `data-copy` says how a row is
// copied (./copy.ts).

import { createMemo, ErrorBoundary, For, type JSX, Match, Show, Switch } from "solid-js"

import type { App } from "../state/app"
import { agentOutcome, batchAtWork, type CallState, callState, launched, targetOf } from "../state/calls"
import type { Card } from "../state/cards"
import { MORE_ROWS, type Page } from "../state/page"
import { batchLine, type Bit, type Body, kindColour, liveRows, OPEN_ROWS, outcome, running, toolView } from "../view/tools"
import type { Block, Item, ItemOf } from "../view/transcript"
import type { DecorationView } from "../view/store"
import { clock, count, dur } from "../view/words"
import { oneLine, revealed, straight } from "../view/unseen"
import { Pictures } from "./attachments"
import { BodyRow } from "./body"
import { answerOf, copyAndTell, outputOf, rowsShown } from "./copy"
import { decorOf, Gutter, Label } from "./decor"
import { foldMessage } from "./heights"
import { MarkdownView } from "./markdown"
import { CopyButton, Icon, Revealed } from "./marks"
import { PlacedAfter } from "./plugin_places"
import { ClearNotice } from "./notice"
import { View } from "./view"
import { nowEvery, read, tick } from "./watch"

export interface BlockProps {
  app: App
  page: Page
  /** The block now: another object with the same key once it grew or folded. */
  block: Block
  /** The card each call waits on, by the call's id. */
  asked: ReadonlyMap<string, Card>
}

/** One block: an item's row, or a batch of tools, folded into one line or not. */
export function BlockView(props: BlockProps) {
  const open = read(props.page.watch, () => props.page.isOpen(props.block.key))
  return (
    <div class="block" data-kind={props.block.items[0]!.kind}>
      <Show when={props.block.folded}>
        <BatchLine app={props.app} asked={props.asked} block={props.block} open={open()} toggle={() => props.page.toggle(props.block.key)} />
      </Show>
      <Show when={!props.block.folded || open()} fallback={<PlacedAfter app={props.app} of={props.page.transcript} items={props.block.items} />}>
        <div class="items" data-in={props.block.folded ? "batch" : undefined}>
          <For each={props.block.items}>
            {(item) => (
              <>
                <ErrorBoundary fallback={undrawn}>
                  <ItemView app={props.app} page={props.page} item={item} asked={props.asked} />
                </ErrorBoundary>
                <PlacedAfter app={props.app} of={props.page.transcript} items={[item]} />
              </>
            )}
          </For>
        </div>
      </Show>
    </div>
  )
}

/** In the place of a row that could not be drawn: without it nothing after it would be drawn either. */
function undrawn(error: unknown) {
  console.error("a message could not be drawn", error)
  return (
    <p class="notice" data-level="error" role="alert">
      This message could not be shown: {oneLine(String(error))}
    </p>
  )
}

interface ItemProps<I extends Item = Item> {
  app: App
  page: Page
  /** Never another one: `<For>` makes a row for each item. */
  item: I
  asked: ReadonlyMap<string, Card>
}

function ItemView(props: ItemProps) {
  const { item } = props
  switch (item.kind) {
    case "user":
      return <UserRow {...props} item={item} />
    case "assistant":
      return <AnswerRow {...props} item={item} />
    case "thinking":
      return <ThoughtRow {...props} item={item} />
    case "tool":
      return <ToolRow {...props} item={item} />
    case "notice":
      return <NoticeRow {...props} item={item} />
  }
}

/** What makes a `div` a button. A drag that selects its text is no click. */
function pressed(act: () => void): JSX.HTMLAttributes<HTMLDivElement> {
  return {
    role: "button",
    tabindex: 0,
    onClick: () => {
      if (getSelection()?.isCollapsed !== false) act()
    },
    onKeyDown: (event) => {
      if (event.target !== event.currentTarget || event.ctrlKey || event.metaKey || event.altKey) return
      if (event.key !== "Enter" && event.key !== " ") return
      // Space scrolls, and held down it would open and close over and over.
      event.preventDefault()
      if (!event.repeat) act()
    },
  }
}

const Chevron = (props: { open: boolean; shown: boolean }) => (
  <span class="chevron" data-open={props.open} data-none={!props.shown} data-copy="none" aria-hidden="true">
    <Icon name="next" small />
  </span>
)

const Bits = (props: { bits: readonly Bit[] }) => <For each={props.bits}>{(bit) => <span data-tone={bit.tone}>{bit.text}</span>}</For>

// Your message: a band; a long one shows its first lines until it is opened.
function UserRow(props: ItemProps<ItemOf<"user">>) {
  const { app, page, item } = props
  const rev = tick(item.watch)
  const open = read(page.watch, () => page.isOpen(item.key))
  const folded = createMemo(() => (rev(), foldMessage(item.text)))
  const pictures = read(app.sends.watch, () => app.sends.picturesOf(item))
  return (
    <div class="user" role="group" aria-label="You">
      <div class="user-text" data-copy="pre">
        {open() ? (rev(), item.text.replace(/\n$/, "")) : folded().text}
      </div>
      <Show when={folded().more > 0}>
        <div class="more" data-copy="none" aria-expanded={open()} {...pressed(() => page.toggle(item.key))}>
          {open() ? "Show less" : `Show ${count(folded().more, "more line")}`}
        </div>
      </Show>
      <Pictures pictures={pictures()} />
      <Show when={(rev(), item.context?.length)}>
        <div class="context" data-copy="line">
          <For each={(rev(), item.context)}>{(source) => <span>{source}</span>}</For>
        </div>
      </Show>
    </div>
  )
}

function AnswerRow(props: ItemProps<ItemOf<"assistant">>) {
  const { app, item } = props
  const rev = tick(item.watch)
  return (
    <div class="answer copy-box" role="group" aria-label="Answer">
      {/* As it was written: its lists, tables and code can be put in any other text. */}
      <Show when={(rev(), item.done)}>
        <CopyButton name="Copy answer" copy={() => copyAndTell(app.tells, answerOf(item.text))} />
      </Show>
      <MarkdownView text={(rev(), item.text)} open={(rev(), !item.done)} openLink={app.native.openLink} tells={app.tells} />
    </div>
  )
}

// A thought: how long it took, and its text once opened. One Claude kept to itself opens nothing.
function ThoughtRow(props: ItemProps<ItemOf<"thinking">>) {
  const { app, page, item } = props
  const rev = tick(item.watch)
  const decor = decorOf(app, () => (rev(), item.id))
  const open = read(page.watch, () => page.isOpen(item.key))
  const text = createMemo(() => (rev(), straight(item.text.trim())))
  const words = () => (rev(), item.ms === undefined ? "Thought" : `Thought for ${Math.max(1, Math.round(item.ms / 1000))}s`)
  return (
    <div class="thought">
      <Show
        when={text()}
        fallback={
          <div class="thought-line">
            {words()}
            <Label views={decor.label()} />
          </div>
        }
      >
        <div class="thought-line" aria-expanded={open()} {...pressed(() => page.toggle(item.key))}>
          <span>{words()}</span>
          <Label views={decor.label()} />
          <Chevron open={open()} shown />
        </div>
        <Show when={open()}>
          <div class="thought-text" data-copy="pre">
            {text()}
          </div>
        </Show>
      </Show>
    </div>
  )
}

function NoticeRow(props: ItemProps<ItemOf<"notice">>) {
  const { item } = props
  const rev = tick(item.watch)
  return (
    <div class="notice" data-level={(rev(), item.level)} data-copy="pre">
      {(rev(), straight(item.text))}
      <ClearNotice app={props.app} id={item.id} />
    </div>
  )
}

/** A line of a tool or batch: a mark, what it is and what came of it. */
function Line(props: {
  kind: string
  state: CallState
  verb: string
  target: string
  result: JSX.Element
  /** It has something to open. */
  opens: boolean
  open: boolean
  act: (() => void) | undefined
  /** It leads to a page of its own, and opens nothing here. */
  leads?: boolean
  /** A plugin's card in its place, which a press treats as the line. */
  card?: DecorationView
}) {
  // Colour alone says these to nobody who listens.
  const said = () => ({ running: "running", waiting: "", done: "", failed: "failed", interrupted: "" })[props.state]
  const attributes = () => (props.act ? { ...pressed(props.act), "aria-expanded": props.leads ? undefined : props.open } : {})
  const Target = () => (
    <bdi class="target" title={revealed(props.target)}>
      <Revealed text={props.target} />
    </bdi>
  )
  const Said = () => (
    <Show when={said()}>
      <span class="said" data-copy="none">
        {said()}
      </span>
    </Show>
  )
  return (
    <Show
      when={props.card}
      fallback={
        <div class="tool" data-kind={props.kind} data-state={props.state} data-copy="line" {...attributes()}>
          <span class="mark" data-copy="none" aria-hidden="true" />
          <span class="verb">{props.verb}</span>
          {/* A name in a right-to-left script must not move what stands beside it. */}
          <Target />
          <Said />
          <span class="result">{props.result}</span>
          <Chevron open={props.open} shown={props.opens} />
        </div>
      }
    >
      {(card) => (
        <div class="tool-card" data-view={card().view} {...attributes()}>
          {/* The line's own words, for a screen reader and for a copy. */}
          <div class="said" data-copy="line">
            <span>{props.verb}</span>
            <Target />
            <Said />
            <span>{props.result}</span>
          </div>
          <div aria-hidden="true" data-copy="none">
            <View view={card()} />
          </div>
        </div>
      )}
    </Show>
  )
}

/** What came of a tool, and how long it took. */
const Came = (props: { right: readonly Bit[]; time?: string }) => (
  <>
    <Bits bits={props.right} />
    <Show when={props.time}>{(time) => <span data-tone="dim">{`${props.right.length > 0 ? ", " : ""}${time()}`}</span>}</Show>
  </>
)

/** How long something runs, each second again. */
function Elapsed(props: { since: number; exact?: boolean }) {
  const now = nowEvery()
  return <>{(props.exact ? dur : clock)(Math.max(0, now() - props.since))}</>
}

function BatchLine(props: { app: App; asked: ReadonlyMap<string, Card>; block: Block; open: boolean; toggle: () => void }) {
  const { session } = props.app
  const agents = read(session.watch, () => session.agents)
  const tools = createMemo(
    () =>
      props.block.items.flatMap((item) => {
        tick(item.watch)()
        return item.kind === "tool" ? [item.tool] : []
      }),
    undefined,
    // A tool changes in place.
    { equals: false },
  )
  const line = createMemo(() => batchLine(tools()))
  /** Its subagents in the background go on once it is folded. */
  const atWork = createMemo(() => batchAtWork(tools(), agents(), props.asked))
  return (
    <Line
      kind="batch"
      state={atWork()?.state ?? "done"}
      verb={count(line().count, "tool")}
      target={line().words}
      result={
        <Show when={atWork()} fallback={<Came right={line().right} time={line().time} />}>
          {(work) => work().words}
        </Show>
      }
      opens
      open={props.open}
      act={props.toggle}
    />
  )
}

function ToolRow(props: ItemProps<ItemOf<"tool">>) {
  const { app, page, item } = props
  const { tool } = item
  const rev = tick(item.watch)
  const wantsOpen = read(page.watch, () => page.isOpen(item.key))
  const card = createMemo(() => props.asked.get(tool.id))
  // A subagent goes by the id of the call that started it.
  const agent = read(app.session.watch, () => app.session.agents.find((a) => a.id === tool.id))
  const limit = read(page.watch, () => page.rowsShown(item.key))

  const decor = decorOf(app, () => tool.id)

  const view = createMemo(() => (rev(), toolView(tool.name, tool.view)))
  const busy = createMemo(() => (rev(), running(tool)))
  const came = createMemo(() => (rev(), running(tool) ? undefined : outcome(tool, limit() > OPEN_ROWS)))
  const state = createMemo(() => (rev(), callState(tool, agent(), card())))
  /** The end of its line, once nothing of it runs: of a background subagent what that did, not that it was started. */
  const end = createMemo(() => {
    const [now, by] = [came(), agent()]
    return by && launched(tool) ? agentOutcome(by) : now
  })
  const opens = () => came()?.open !== undefined
  const open = () => opens() && wantsOpen()
  const act = () => {
    if (agent()) return () => app.session.view(tool.id)
    return opens() ? () => page.toggle(item.key) : undefined
  }
  /** When it started; a window that came later knows it of a subagent only. */
  const since = () => (rev(), tool.started ?? agent()?.started_at)
  const doing = () => {
    const action = oneLine(agent()?.action ?? "")
    return action ? `${action}${since() === undefined ? "" : ", "}` : ""
  }
  const live = createMemo(() => (rev(), busy() ? liveRows(tool) : []))

  return (
    <div class="call">
      <Gutter app={app} views={decor.gutter()} />
      <Line
        // A call that waits for the user shows as the app says it; a subagent's card says itself that the subagent does.
        card={card() && !agent() ? undefined : decor.replace()}
        kind={kindColour(view().kind)}
        state={state()}
        verb={view().verb}
        target={(rev(), targetOf(tool, agent()))}
        opens={opens() || agent() !== undefined}
        open={open()}
        leads={agent() !== undefined}
        act={act()}
        result={
          <Switch fallback={<Came right={end()?.right ?? []} time={end()?.time} />}>
            <Match when={state() === "waiting"}>
              waiting for you
              <Show when={card()?.at}>
                {(at) => (
                  <>
                    , <Elapsed since={at()} />
                  </>
                )}
              </Show>
            </Match>
            <Match when={state() === "running"}>
              {doing()}
              <Show when={since()}>{(at) => <Elapsed since={at()} exact />}</Show>
            </Match>
          </Switch>
        }
      />
      <Show when={live().length > 0}>
        <div class="body" data-kind="lines" data-live="">
          <For each={live()}>{(row) => <BodyRow row={row} />}</For>
        </div>
      </Show>
      <Show when={came()?.shown}>{(body) => <BodyView body={body()} />}</Show>
      <Show when={open() ? came()?.open : undefined}>
        {(body) => (
          <div class="copy-box">
            <CopyButton
              name={body().kind === "diff" ? "Copy diff" : "Copy output"}
              copy={() => {
                const { text, cut } = outputOf(tool)
                copyAndTell(app.tells, text, cut)
              }}
            />
            <div>
              <BodyView body={body()} limit={limit()} more={() => page.showMore(item.key)} />
            </div>
          </div>
        )}
      </Show>
    </div>
  )
}

/** The rows under a tool: at most `limit` of them, and `more` to see others. */
function BodyView(props: { body: Body; limit?: number; more?: () => void }) {
  const rows = createMemo(() => rowsShown(props.body, props.limit))
  const hidden = () => props.body.hidden + props.body.rows.length - rows().length
  const More = () => (
    <Show when={hidden() > 0 && props.more}>
      {(more) => (
        <div class="more" data-copy="none" {...pressed(() => more()())}>
          {`${count(hidden(), props.body.hiddenAt === "start" ? "earlier line" : "more line")}, show ${hidden() > MORE_ROWS ? "some" : "them"}`}
        </div>
      )}
    </Show>
  )
  return (
    <>
      <Show when={props.body.hiddenAt === "start"}>
        <More />
      </Show>
      <div class="body" data-kind={props.body.kind} data-block="">
        <For each={rows()}>{(row) => <BodyRow row={row} />}</For>
      </div>
      <Show when={props.body.hiddenAt === "end"}>
        <More />
      </Show>
    </>
  )
}
