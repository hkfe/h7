// The agents' sidebar, right of the thread: how many are at work, then each
// where it stands (../state/swarm.ts), with its tokens and its time. A press
// shows one's page in the thread's place; ./agents_page.tsx is the same in
// full.

import { createEffect, createMemo, createSignal, For, type JSX, Match, on, onMount, Show, Switch } from "solid-js"

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { activeOf, type AgentRow, MANY, type Place, swarmOf, type SwarmRow, type Totals, type Under } from "../state/swarm"
import { wasStopped } from "../state/tasks"
import { oneLine } from "../view/unseen"
import { amount, noteOf, span } from "./agent_words"
import { foldKey, stepped } from "./keys"
import { Icon } from "./marks"
import { nowEvery, read } from "./watch"

export const HEADS: Record<Place, string> = { needs: "Needs you", working: "Working", failed: "Failed", finished: "Finished" }

/** The line under the head: as many of each as its section has. */
const COUNTS: readonly [Place, string][] = [
  ["needs", "waiting"],
  ["working", "working"],
  ["failed", "failed"],
  ["finished", "finished"],
]

/** Deeper than this a row goes no further in: its name needs the room. */
export const DEEPEST = 5

export const nameOf = (agent: Agent) => oneLine(agent.name) || "agent"

/** To a screen reader, what the mark says. */
export const stateOf = (agent: Agent) => (wasStopped(agent) ? "stopped" : { running: "working", waiting: "needs you", done: "done", failed: "failed" }[agent.state])

/** `4 of 9`: how many of its swarm are done. `open`: those under it show; if not, it is told here that one of them waits. */
export const Part = (props: { of: Under; open: boolean }) => (
  <span class="swarm-part" data-waits={!props.open && props.of.waits > 0 ? "" : undefined}>
    {props.of.done} of {props.of.all}
  </span>
)

/** Shows the sidebar, which has its own button to go: while it shows, this one is away, as in a thread without subagents. */
export function SwarmButton(props: { app: App; shown: boolean; show: () => void }) {
  const { session } = props.app
  const agents = read(session.watch, () => session.agents)
  const active = () => activeOf(agents())
  const waits = () => agents().some((agent) => agent.state === "waiting")
  return (
    <Show when={agents().length > 0 && !props.shown}>
      <button type="button" class="swarm-button" aria-expanded={false} title="Show the agents" onClick={() => props.show()}>
        <Show when={active() > 0}>
          <span class="mark" data-mark={waits() ? "needs" : "working"} />
        </Show>
        Agents <b>{active() > 0 ? `${active()}/${agents().length}` : agents().length}</b>
      </button>
    </Show>
  )
}

/** A thin bar: how much is done, at work and failed. The words beside it say the same. */
export function Progress(props: { totals: Totals }) {
  const Bar = (part: { name: string; of: number }) => (
    <Show when={part.of > 0}>
      <i data-part={part.name} style={{ "flex-grow": part.of }} />
    </Show>
  )
  return (
    <div class="swarm-bar" aria-hidden="true">
      <Bar name="finished" of={props.totals.finished} />
      <Bar name="working" of={props.totals.needs + props.totals.working} />
      <Bar name="failed" of={props.totals.failed} />
    </div>
  )
}

/**
 * The row Tab goes to, of those with `keys`: the one the keys were on last
 * (`cursor`), or once it is gone the one that has come in its place, or
 * `other`. `place`: where the row was before this began.
 */
export function stopOf(cursor: () => string | undefined, keys: () => readonly string[], other: () => string | undefined, place = 0): () => string | undefined {
  return createMemo(() => {
    const key = cursor()
    if (key === undefined) return other()
    const at = keys().indexOf(key)
    if (at < 0) return keys()[Math.min(place, keys().length - 1)] ?? other()
    place = at
    return key
  })
}

/** What the arrows, Home and End do among the rows of `list`; left and right are `fold`'s, true when the row did so. */
export function rowKeys(event: KeyboardEvent, list: HTMLElement, fold: (key: string, open: boolean) => boolean) {
  if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  const open = foldKey(event)
  if (open !== undefined && fold((event.target as HTMLElement).dataset.row ?? "", open)) return event.preventDefault()
  const rows = [...list.querySelectorAll<HTMLElement>("[data-row]")]
  const to = stepped(event.key, rows.indexOf(document.activeElement as HTMLElement), rows.length)
  if (to === undefined) return
  event.preventDefault()
  rows[to]?.focus()
}

export function SwarmPanel(props: {
  app: App
  /** What the user opened and closed, by row; the window keeps it while the sidebar is away. */
  chosen: ReadonlyMap<string, boolean>
  choose: (key: string, open: boolean) => void
  /** The user asked for it: it takes the keys. */
  asked: boolean
  /** A page was asked for. */
  opened: () => void
  /** To the page of all agents. */
  expand: () => void
  close: () => void
}) {
  const { session } = props.app
  let list: HTMLUListElement | undefined
  const agents = read(session.watch, () => session.agents)
  const viewing = read(session.watch, () => session.viewing)
  const past = read(session.watch, () => session.past)
  const busy = read(session.watch, () => session.info?.busy === true)
  const cwd = read(session.watch, () => session.info?.cwd)
  const cards = read(session.watch, () => session.cards)
  const asks = () => cards().some((card) => card.agentId === undefined)
  const inList = () => list?.contains(document.activeElement) ?? false
  let wasInList = false
  const swarm = createMemo(() => {
    // Before the rows move: one that moves or goes loses the focus.
    wasInList = inList()
    return swarmOf(agents(), props.chosen, viewing(), past())
  })
  const totals = () => swarm().totals
  const byKey = createMemo(() => new Map(swarm().rows.map((row) => [row.key, row])))
  const now = nowEvery()
  /** The row Tab goes to; the arrows go on from it. */
  const [cursor, setCursor] = createSignal<string>()
  /** The rows that take the keys: the head of an open section does not. */
  const keys = createMemo(() => swarm().rows.flatMap((row) => (row.kind === "head" && row.open === undefined ? [] : [row.key])))
  const below = stopOf(cursor, keys, () => viewing() ?? "main")
  const stop = () => (cursor() === "main" ? "main" : below())

  // Nothing with the keys, the next Esc would stop the turn.
  createEffect(
    on(swarm, () => {
      if (wasInList && !inList()) list?.querySelector<HTMLElement>('[data-row][tabindex="0"]')?.focus()
    }),
  )

  const view = (id: string | undefined) => {
    session.view(id)
    props.opened()
  }
  onMount(() => props.asked && list?.querySelector<HTMLElement>('[aria-current="true"]')?.focus())
  createEffect(on(viewing, () => list?.querySelector('[aria-current="true"]')?.scrollIntoView({ block: "nearest" })))

  const fold = (key: string, open: boolean) => {
    const row = byKey().get(key)
    if (row?.open === undefined || row.open === open) return false
    props.choose(key, open)
    return true
  }

  /** A row that opens and closes what is under it. */
  const Fold = (one: { key: string; class: string; open: boolean; children: JSX.Element; count: number }) => (
    <button
      type="button"
      class={`${one.class} button-row`}
      data-row={one.key}
      tabindex={stop() === one.key ? 0 : -1}
      aria-expanded={one.open}
      onFocus={() => setCursor(one.key)}
      onClick={() => props.choose(one.key, !one.open)}
    >
      <Chevron open={one.open} />
      {one.children}
      <span class="swarm-n">{one.count}</span>
    </button>
  )

  const AgentLine = (one: { row: AgentRow }) => {
    const agent = () => one.row.agent
    const under = () => one.row.under
    const current = () => agent().id === viewing()
    /** Listed by itself, the swarm it is of is not over it. */
    const starter = () => (one.row.depth === 0 ? session.starterOf(agent().id) : undefined)
    const note = () => noteOf(agent(), cwd(), cards().find((card) => card.agentId === agent().id), under())
    /** What it does has a line of its own while there are few. */
    const says = () => one.row.place === "needs" || (one.row.place === "working" && (totals().working <= MANY || current()))
    /** With a line for it, how far its swarm is stands there: the name needs the room. */
    const part = () => under() && <Part of={under()!} open={one.row.open === true} />
    return (
      <>
        <Show when={one.row.open !== undefined}>
          <button
            type="button"
            class="swarm-fold"
            tabindex={-1}
            aria-label={`${one.row.open ? "Hide" : "Show"} the agents of ${nameOf(agent())}`}
            aria-expanded={one.row.open}
            onClick={() => props.choose(one.row.key, !one.row.open)}
          >
            <Chevron open={one.row.open!} />
          </button>
        </Show>
        <button
          type="button"
          class="swarm-agent button-row"
          data-row={one.row.key}
          data-mark={one.row.mark}
          data-place={one.row.place}
          aria-current={current() ? "true" : undefined}
          tabindex={stop() === one.row.key ? 0 : -1}
          title={[nameOf(agent()), note(), starter() && `of ${nameOf(starter()!)}`].filter(Boolean).join("\n")}
          onFocus={() => setCursor(one.row.key)}
          onClick={() => view(agent().id)}
        >
          <span class="mark" role="img" aria-label={stateOf(agent())} />
          <span class="swarm-name">{nameOf(agent())}</span>
          <Show when={!says()}>{part()}</Show>
          <span class="swarm-tokens">{amount(agent().tokens + (under()?.tokens ?? 0))}</span>
          <span class="swarm-time">{span((agent().ended_at ?? now()) - agent().started_at)}</span>
          <Show when={says() && (note() || under())}>
            <span class="swarm-note">
              {part()}
              {under() && note() ? " · " : ""}
              {note()}
            </span>
          </Show>
        </button>
      </>
    )
  }

  /** By its key: the element stays while what it says changes. */
  const Row = (row: { key: string }) => {
    // One that goes is read once more before its element does.
    const line = createMemo<SwarmRow>((last) => byKey().get(row.key) ?? last, byKey().get(row.key)!)
    const is = <K extends SwarmRow["kind"]>(kind: K) => (line().kind === kind ? (line() as Extract<SwarmRow, { kind: K }>) : undefined)
    return (
      <li data-kind={line().kind} data-depth={Math.min(is("agent")?.depth ?? 0, DEEPEST) || undefined}>
        <Switch>
          <Match when={is("head")}>
            {(one) => (
              <Show
                when={one().open !== undefined}
                fallback={
                  <h3 class="swarm-section" data-place={one().place}>
                    {HEADS[one().place]} <span class="swarm-n">{one().count}</span>
                  </h3>
                }
              >
                <Fold key={row.key} class="swarm-section" open={one().open!} count={one().count}>
                  {HEADS[one().place]}
                </Fold>
              </Show>
            )}
          </Match>
          <Match when={is("group")}>
            {(one) => (
              <Fold key={row.key} class="swarm-group" open={one().open} count={one().count}>
                <span class="swarm-name">{nameOf(one().of)}</span>
              </Fold>
            )}
          </Match>
          <Match when={is("agent")}>{(one) => <AgentLine row={one()} />}</Match>
        </Switch>
      </li>
    )
  }

  return (
    <aside class="swarm" aria-label="Agents">
      <header class="swarm-head">
        <h2>Agents</h2>
        <span class="swarm-spent">{totals().tokens > 0 ? `${amount(totals().tokens)} tokens` : ""}</span>
        <button type="button" class="side-icon swarm-expand" aria-label="Show the agents in full" title="Show the agents in full" onClick={() => props.expand()}>
          <Icon name="expand" />
        </button>
        <button type="button" class="side-icon swarm-close" aria-label="Hide the agents" title="Hide the agents" onClick={() => props.close()}>
          <Icon name="close" />
        </button>
      </header>
      <p class="swarm-counts">
        <For each={COUNTS.filter(([place]) => totals()[place] > 0)}>
          {([place, word]) => (
            <span data-place={place}>
              {totals()[place]} {word}
            </span>
          )}
        </For>
      </p>
      <Progress totals={totals()} />
      <ul class="swarm-list" ref={list} onKeyDown={(event) => rowKeys(event, list!, fold)}>
        <li>
          <button
            type="button"
            class="swarm-agent button-row"
            data-row="main"
            aria-current={viewing() === undefined ? "true" : undefined}
            tabindex={stop() === "main" ? 0 : -1}
            onFocus={() => setCursor("main")}
            onClick={() => view(undefined)}
          >
            <span class="mark" data-mark={asks() ? "needs" : busy() ? "working" : "idle"} role="img" aria-label={asks() ? "needs you" : busy() ? "working" : "idle"} />
            <span class="swarm-name">Main agent</span>
          </button>
        </li>
        <For each={swarm().rows.map((row) => row.key)}>{(key) => <Row key={key} />}</For>
      </ul>
    </aside>
  )
}

export const Chevron = (props: { open: boolean }) => <Icon name={props.open ? "fold" : "next"} small />
