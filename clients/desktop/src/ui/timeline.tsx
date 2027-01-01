// The agents' page as a timeline: when each ran, on one line of time that all
// rows share (../state/timeline.ts). The page (./agents_page.tsx) has the
// rows, their names and their keys, as for its table; here is what stands
// right of a name, and the line of time over the rows and through them.

import { Index, Show } from "solid-js"

import { daysOf, type Timeline, type TimeRow, timeOf } from "../state/timeline"
import { count } from "../view/words"
import { amount, span } from "./agent_words"
import { Chevron, nameOf, stateOf } from "./swarm"

/** For words that a screen reader may say again whenever they change: of one at work, in minutes. */
function lastedWords({ running, ms, endless }: TimeRow["bar"]): string {
  if (endless) return "its end is not known"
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

/** `14:02 to 14:31`, with the days where it is not one; `since 14:02` while it runs. */
function whenOf({ from, to, running, endless }: TimeRow["bar"]): string {
  const day = daysOf(from, from)
  const at = (time: number) => (day === daysOf(to, to) ? "" : `${daysOf(time, time)} `) + timeOf(time)
  if (endless) return `began ${at(from)}`
  return running ? `since ${at(from)}` : `${at(from)} to ${at(to)}`
}

/** A row to a screen reader, which has no bar to look at. */
export function rowWords(row: TimeRow): string {
  const { agent, bar, under } = row
  return [
    nameOf(agent),
    agent.state === "waiting" ? "waits for your answer" : stateOf(agent),
    ...(under ? [`${under.done} of ${under.all} done`] : []),
    ...hiddenWords(row),
    lastedWords(bar),
    whenOf(bar),
  ].join(", ")
}

/** The bar and how long; `note`: what it does or came to. */
export function TimeCells(props: { row: TimeRow; note: string }) {
  const tokens = () => props.row.agent.tokens + (props.row.under?.tokens ?? 0)
  const title = () => [props.note, ...hiddenWords(props.row), whenOf(props.row.bar), tokens() > 0 && `${amount(tokens())} tokens`].filter(Boolean).join("\n")
  /** One that a closed row hides waits. */
  const waits = () => props.row.open === false && props.row.under!.waits > 0 && props.row.agent.state !== "waiting"
  return (
    <>
      <span role="gridcell" class="time-bar" data-running={props.row.bar.running ? "" : undefined} data-under={props.row.under ? "" : undefined} data-waits={waits() ? "" : undefined} title={title()}>
        <Show when={props.row.inside}>
          {/* The least a bar is wide must not take it over the end. */}
          <i style={{ left: `min(${props.row.bar.left}%, 100% - 3px)`, width: `${props.row.bar.width}%` }} />
        </Show>
      </span>
      <span role="gridcell" class="agents-time" data-long={props.row.longest || props.row.under ? "" : undefined} title={title()}>
        {props.row.bar.endless ? "" : span(props.row.bar.ms)}
      </span>
    </>
  )
}

/** Over the rows, and there while they scroll: the day, the way to what ran before and after, and the time of day. */
export function TimeAxis(props: { line: Timeline; to: (end: number) => void }) {
  const Step = (step: { back?: boolean }) => {
    const more = () => (step.back ? props.line.earlier : props.line.later)
    const name = () => `${step.back ? "Earlier" : "Later"}${more() > 0 ? `: ${count(more(), "agent")}` : ""}`
    return (
      <button type="button" class="time-step" data-back={step.back ? "" : undefined} aria-label={name()} title={name()} disabled={step.back ? props.line.to <= props.line.first : props.line.to >= props.line.last} onClick={() => props.to(step.back ? props.line.back : props.line.next)}>
        <Chevron open={false} />
      </button>
    )
  }
  return (
    <div class="agents-columns time-head">
      <div class="time-days">
        <Show when={props.line.to > 0}>
          <Step back />
          <span>{daysOf(props.line.from, props.line.to)}</span>
          <Step />
        </Show>
      </div>
      <div class="time-axis" aria-hidden="true">
        <Index each={props.line.ticks}>
          {(tick) => (
            <span data-minor={tick().minor ? "" : undefined} data-late={props.line.live && tick().at > 80 ? "" : undefined} style={{ left: `max(${tick().at}%, var(--edge))` }}>
              {tick().label}
            </span>
          )}
        </Index>
        <Show when={props.line.live}>
          <span class="time-end">now</span>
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
          <Index each={props.line.ticks}>{(tick) => <i style={{ left: `${tick().at}%` }} />}</Index>
          <i class="time-end" data-live={props.line.live ? "" : undefined} />
        </div>
      </div>
    </Show>
  )
}
