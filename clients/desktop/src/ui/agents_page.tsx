// All of the thread's agents in the thread's place: a table with each under
// the one that started it, by where they stand or a column the user chose,
// all of them or some. A press shows one's own page.

import { createEffect, createMemo, createSignal, For, on, onMount, Show } from "solid-js"

import type { App } from "../state/app"
import { type AgentRow, type Column, type Filter, type Sort, tableOf } from "../state/swarm"
import { count } from "../view/words"
import { amount, noteOf, span } from "./agent_words"
import { Icon } from "./marks"
import { Chevron, DEEPEST, HEADS, nameOf, Part, Progress, rowKeys, stateOf, stopOf } from "./swarm"
import { nowEvery, read } from "./watch"

/** Each filter, and what stands in place of the rows when none passes it. */
const FILTERS: readonly [filter: Filter, none: string][] = [
  ["all", "No agents"],
  ["needs", "None waits for you"],
  ["working", "No agent works"],
  ["failed", "None failed since your last message"],
  ["finished", "None has finished"],
]

/** How the user left the page: it opens so again. */
export interface PageKept {
  filter: Filter
  sort: Sort
  /** What they opened and closed. */
  chosen: ReadonlyMap<string, boolean>
  /** The row the keys were on, and where it stood. */
  cursor?: string
  place: number
  top: number
}

export const newPage = (): PageKept => ({ filter: "all", sort: { by: "state", down: false }, chosen: new Map(), place: 0, top: 0 })

/** Each column, and whether its largest is first when it is pressed. */
const COLUMNS: readonly [by: Column, name: string, down: boolean][] = [
  ["agent", "Agent", false],
  ["state", "State", false],
  ["tools", "Tools", true],
  ["tokens", "Tokens", true],
  ["time", "Time", true],
]

/** Left and right among the buttons of a bar, which is one stop for Tab. */
function barKeys(event: KeyboardEvent & { currentTarget: HTMLElement }) {
  const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key]
  if (by === undefined || event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  event.preventDefault()
  const all = [...event.currentTarget.querySelectorAll<HTMLElement>("button")]
  all[(all.indexOf(document.activeElement as HTMLElement) + by + all.length) % all.length]?.focus()
}

/** `kept` is written as the user goes on. */
export function AgentsPage(props: { app: App; kept: PageKept; opened: (id: string) => void; close: () => void }) {
  const { session } = props.app
  const { kept } = props
  let list!: HTMLDivElement
  const agents = read(session.watch, () => session.agents)
  const viewing = read(session.watch, () => session.viewing)
  const past = read(session.watch, () => session.past)
  const cwd = read(session.watch, () => session.info?.cwd)
  const cards = read(session.watch, () => session.cards)
  const now = nowEvery()
  const [filter, setFilter] = createSignal(kept.filter)
  const [sort, setSort] = createSignal(kept.sort)
  const [chosen, setChosen] = createSignal(kept.chosen)
  const inList = () => list?.contains(document.activeElement) ?? false
  let wasInList = false
  const table = createMemo(() => {
    // Before the rows move: one that moves or goes loses the focus.
    wasInList = inList()
    return tableOf(agents(), { filter: filter(), sort: sort(), chosen: chosen(), past: past() })
  })
  const totals = () => table().totals
  const byKey = createMemo(() => new Map(table().rows.map((row) => [row.key, row])))
  const [cursor, setCursor] = createSignal(kept.cursor)
  const keys = createMemo(() => table().rows.map((row) => row.key))
  const stop = stopOf(cursor, keys, () => [viewing(), keys()[0]].find((key) => key !== undefined && byKey().has(key)), kept.place)
  const toStop = () => list.querySelector<HTMLElement>('[data-row][tabindex="0"]')?.focus()
  createEffect(() => {
    const at = keys().indexOf(cursor() ?? "")
    Object.assign(kept, { filter: filter(), sort: sort(), chosen: chosen(), cursor: cursor(), ...(at < 0 ? {} : { place: at }) })
  })
  createEffect(on(table, () => wasInList && !inList() && toStop()))
  onMount(() => {
    list.scrollTop = kept.top
    toStop()
  })

  const choose = (key: string, open: boolean) => setChosen(new Map(chosen()).set(key, open))
  const fold = (key: string, open: boolean) => {
    const row = byKey().get(key)
    if (row?.open === undefined || row.open === open) return false
    choose(key, open)
    return true
  }
  const onKey = (event: KeyboardEvent) => {
    const key = (event.target as HTMLElement).dataset.row
    if (key !== undefined && (event.key === "Enter" || event.key === " ") && !event.isComposing) {
      event.preventDefault()
      if (!event.repeat) props.opened(key)
    } else rowKeys(event, list, fold)
  }
  /** Other rows, or in another order: from the first of them. */
  const anew = (change: () => void) => {
    setCursor(undefined)
    change()
    list.scrollTop = 0
  }
  const press = (by: Column, down: boolean) => anew(() => setSort(sort().by === by ? { by, down: !sort().down } : { by, down }))

  /** By its key: the element stays while what it says changes. */
  const Row = (row: { key: string }) => {
    const line = createMemo<AgentRow>((last) => byKey().get(row.key) ?? last, byKey().get(row.key)!)
    const agent = () => line().agent
    const under = () => line().under
    const note = () => noteOf(agent(), cwd(), cards().find((card) => card.agentId === agent().id), under())
    return (
      <div
        role="row"
        class="agents-row"
        data-row={row.key}
        data-mark={line().mark}
        data-place={line().place}
        data-depth={Math.min(line().depth, DEEPEST) || undefined}
        aria-level={line().depth + 1}
        aria-expanded={line().open}
        aria-current={agent().id === viewing() ? "true" : undefined}
        tabindex={stop() === row.key ? 0 : -1}
        onFocus={() => setCursor(row.key)}
        onClick={() => props.opened(row.key)}
      >
        <span role="gridcell" class="agents-name">
          <Show when={line().open !== undefined}>
            <button
              type="button"
              class="swarm-fold"
              tabindex={-1}
              aria-label={`${line().open ? "Hide" : "Show"} the agents of ${nameOf(agent())}`}
              aria-expanded={line().open}
              onClick={(event) => {
                event.stopPropagation()
                choose(row.key, !line().open)
              }}
            >
              <Chevron open={line().open!} />
            </button>
          </Show>
          <span class="mark" data-mark={line().mark} role="img" aria-label={stateOf(agent())} />
          <span class="swarm-name" title={nameOf(agent())}>
            {nameOf(agent())}
          </span>
          <Show when={under()}>{(under) => <Part of={under()} open={line().open === true} />}</Show>
        </span>
        <span role="gridcell" class="agents-state" title={note()}>
          {note()}
        </span>
        <span role="gridcell" class="agents-tools">
          {(agent().tools + (under()?.tools ?? 0)).toLocaleString("en-US")}
        </span>
        <span role="gridcell" class="agents-tokens">
          {amount(agent().tokens + (under()?.tokens ?? 0))}
        </span>
        <span role="gridcell" class="agents-time">
          {span((agent().ended_at ?? now()) - agent().started_at)}
        </span>
      </div>
    )
  }

  return (
    <section class="agents-page" aria-label="Agents">
      <header class="agents-head">
        <h2>Agents</h2>
        <div class="agents-filters" role="group" aria-label="Which agents" onKeyDown={barKeys}>
          {/* That none waits goes without saying. */}
          <For each={FILTERS.filter(([one]) => one !== "needs" || filter() === one || totals().needs > 0)}>
            {([one]) => (
              <button type="button" aria-pressed={filter() === one} tabindex={filter() === one ? 0 : -1} onClick={() => anew(() => setFilter(one))}>
                {one === "all" ? "All" : HEADS[one]} <span class="swarm-n">{totals()[one]}</span>
              </button>
            )}
          </For>
        </div>
        <p class="agents-totals">{[totals().tokens > 0 && `${amount(totals().tokens)} tokens`, totals().tools > 0 && count(totals().tools, "tool")].filter(Boolean).join(" · ")}</p>
        <button type="button" class="side-icon agents-close" aria-label="Back to the thread" title="Back to the thread (esc)" onClick={() => props.close()}>
          <Icon name="close" />
        </button>
      </header>
      <Progress totals={totals()} />
      <div class="agents-table" role="treegrid" aria-label="Agents">
        <div class="agents-columns" role="row" onKeyDown={barKeys}>
          <For each={COLUMNS}>
            {([by, name, down]) => (
              <span role="columnheader" class={`agents-${by === "agent" ? "name" : by}`} aria-sort={sort().by === by ? (sort().down ? "descending" : "ascending") : "none"}>
                <button type="button" tabindex={sort().by === by ? 0 : -1} data-sorted={sort().by === by ? (sort().down ? "down" : "up") : undefined} onClick={() => press(by, down)}>
                  {name}
                </button>
              </span>
            )}
          </For>
        </div>
        <div class="agents-rows" role="rowgroup" ref={list} onKeyDown={onKey} onScroll={() => (kept.top = list.scrollTop)}>
          <For each={keys()} fallback={<p class="agents-none">{FILTERS.find(([one]) => one === filter())![1]}</p>}>
            {(key) => <Row key={key} />}
          </For>
        </div>
      </div>
    </section>
  )
}
