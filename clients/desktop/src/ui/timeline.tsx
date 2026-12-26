// The agents' page as a timeline: when each ran, on one line of time that all
// rows share (../state/timeline.ts). The page (./agents_page.tsx) has the
// rows, their names and their keys, as for its table; here is what stands
// right of a name, and the line of time over the rows and through them.

import { type Accessor, Index, Show } from "solid-js"

import type { Break, Timeline, TimeRow } from "../state/timeline"
import { count } from "../view/words"
import { amount, span } from "./agent_words"
import { nameOf, stateOf } from "./swarm"

/** For words that a screen reader may say again whenever they change: of one at work, in minutes. */
function lastedWords({ running, ms }: TimeRow["bar"]): string {
  if (!running || ms >= 3_600_000) return span(ms)
  return ms < 60_000 ? "under a minute" : count(Math.floor(ms / 60_000), "minute")
}

/** What a closed swarm hides: who waits in it, and who works while the one over them is done. */
function hiddenWords({ open, under, agent }: TimeRow): string[] {
  if (open !== false || !under) return []
  const { waits, works } = under
  return [
    ...(waits > 0 ? [`${waits} ${waits === 1 ? "waits" : "wait"} for your answer`] : []),
    ...(works > 0 && agent.state !== "running" ? [`${works} still ${works === 1 ? "works" : "work"}`] : []),
  ]
}

const gapWords = (ms: number) => `${span(ms)} in which no agent ran`

/** A row to a screen reader, which has no bar to look at. */
export function rowWords(row: TimeRow, from: number): string {
  const { agent, bar, under, gap } = row
  const after = agent.started_at - from
  return [
    nameOf(agent),
    agent.state === "waiting" ? "waits for your answer" : stateOf(agent),
    ...(under ? [`${under.done} of ${under.all} done`] : []),
    ...hiddenWords(row),
    lastedWords(bar),
    after < 1000 ? "began first" : `began ${span(after)} after the first`,
    ...(gap === undefined ? [] : [`after ${gapWords(gap)}`]),
  ].join(", ")
}

/** The bar and how long; `note`: what it does or came to, `breaks`: the line's, each there to point at in every row. */
export function TimeCells(props: { row: TimeRow; note: string; breaks: readonly Break[] }) {
  const tokens = () => props.row.agent.tokens + (props.row.under?.tokens ?? 0)
  const title = () => [props.note, ...hiddenWords(props.row), tokens() > 0 && `${amount(tokens())} tokens`, props.row.gap !== undefined && `Began after ${gapWords(props.row.gap)}`].filter(Boolean).join("\n")
  /** One that a closed row hides waits. */
  const waits = () => props.row.open === false && props.row.under!.waits > 0 && props.row.agent.state !== "waiting"
  return (
    <>
      <span role="gridcell" class="time-bar" data-running={props.row.bar.running ? "" : undefined} data-under={props.row.under ? "" : undefined} data-waits={waits() ? "" : undefined} title={title()}>
        {/* The least a bar is wide must not take it over the end. */}
        <i style={{ left: `min(${props.row.bar.left}%, 100% - 3px)`, width: `${props.row.bar.width}%` }} />
        {/* In the row, not over it: a press is still the row's. */}
        <Index each={props.breaks}>{(one) => <span class="time-gap" style={placeOf(one)} title={gapWords(one().ms)} />}</Index>
      </span>
      <span role="gridcell" class="agents-time" data-long={props.row.longest || props.row.under ? "" : undefined} title={title()}>
        {span(props.row.bar.ms)}
      </span>
    </>
  )
}

const placeOf = (one: Accessor<Break>) => ({ left: `${one().at}%`, width: `${one().width}%` })

/** By their place, not by what they are: all are new each second, and their elements stay. */
const Breaks = (props: { of: readonly Break[]; titled?: boolean }) => (
  <Index each={props.of}>{(one) => <i class="time-break" style={placeOf(one)} title={props.titled ? gapWords(one().ms) : undefined} />}</Index>
)

/** Over the rows, and there while they scroll. The rows say when each began themselves. */
export function TimeAxis(props: { line: Timeline }) {
  return (
    <div class="agents-columns time-head" aria-hidden="true">
      <div class="time-axis">
        <Breaks of={props.line.breaks} titled />
        <Index each={props.line.ticks}>
          {(tick) => (
            <span data-beside={tick().beside ? "" : undefined} style={{ left: `${tick().at}%` }}>
              {tick().label}
            </span>
          )}
        </Index>
        <Show when={props.line.rows.length > 0}>
          <span class="time-end" data-live={props.line.live ? "" : undefined}>
            {props.line.end}
          </span>
        </Show>
      </div>
    </div>
  )
}

/** The hairlines through all rows. */
export function TimeLines(props: { line: Timeline }) {
  return (
    <Show when={props.line.rows.length > 0}>
      <div class="time-lines" aria-hidden="true">
        <div>
          <Breaks of={props.line.breaks} />
          <Index each={props.line.ticks}>{(tick) => <i style={{ left: `${tick().at}%` }} />}</Index>
          <i class="time-end" data-live={props.line.live ? "" : undefined} />
        </div>
      </div>
    </Show>
  )
}
