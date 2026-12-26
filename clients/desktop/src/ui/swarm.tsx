// The agents' sidebar, right of the thread: the main agent, and under it
// each subagent with what it does, how it went and how long it took
// (../state/swarm.ts). A press shows one's page in the thread's place.

import { createEffect, createMemo, createSignal, For, Match, on, onMount, Show, Switch } from "solid-js"

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { swarmOf, type SwarmRow, type Under } from "../state/swarm"
import { endsSay, wasStopped } from "../state/tasks"
import { oneLine } from "../view/unseen"
import { clock } from "../view/words"
import { foldKey, stepped } from "./keys"
import { nowEvery, read } from "./watch"

const STATES: Record<Agent["state"], string> = { running: "working", waiting: "needs you", done: "done", failed: "failed" }

/** Deeper than this a row goes no further in: its name needs the room. */
const DEEPEST = 5

/** What an agent does now, or what came of it. */
function noteOf(agent: Agent, under?: Under): string {
  if (agent.state === "waiting") return "Waits for your answer"
  if (agent.state === "running") return oneLine(agent.action ?? "") || (under ? "Working" : "Starting")
  if (wasStopped(agent)) return "Stopped"
  return oneLine(agent.result ?? "") || (agent.state === "failed" ? "Failed" : "Done")
}

/** `2 of 5 done · 1 failed · 1 stopped`, of the agents under one. */
function underSays({ all, left, waits, failed, stopped }: Under): string {
  return [`${all - left - failed - stopped} of ${all} done`, waits > 0 && `${waits} waiting`, failed > 0 && `${failed} failed`, stopped > 0 && `${stopped} stopped`].filter(Boolean).join(" · ")
}

/** Shows the sidebar, which has its own button to go: while it shows, this one is away, as in a thread without subagents. */
export function SwarmButton(props: { app: App; shown: boolean; show: () => void }) {
  const { session } = props.app
  const agents = read(session.watch, () => session.agents)
  const active = () => agents().filter((agent) => agent.state === "running" || agent.state === "waiting").length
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

export function SwarmPanel(props: {
  app: App
  /** What the user opened and closed, by row; the window keeps it while the sidebar is away. */
  chosen: ReadonlyMap<string, boolean>
  choose: (key: string, open: boolean) => void
  /** The user asked for it: it takes the keys. */
  asked: boolean
  /** A page was asked for. */
  opened: () => void
  close: () => void
}) {
  const { session } = props.app
  let list: HTMLUListElement | undefined
  const agents = read(session.watch, () => session.agents)
  const viewing = read(session.watch, () => session.viewing)
  const past = read(session.watch, () => session.past)
  const busy = read(session.watch, () => session.info?.busy === true)
  const asks = read(session.watch, () => session.cards.some((card) => card.agentId === undefined))
  const inList = () => list?.contains(document.activeElement) ?? false
  let wasInList = false
  const swarm = createMemo(() => {
    // Before the rows move: one that moves or goes loses the focus.
    wasInList = inList()
    return swarmOf(agents(), props.chosen, viewing(), past())
  })
  const byKey = createMemo(() => new Map(swarm().rows.map((row) => [row.key, row])))
  const now = nowEvery()
  /** The row Tab goes to; the arrows go on from it. */
  const [cursor, setCursor] = createSignal<string>()
  const stop = createMemo(() => (byKey().has(cursor() ?? "") ? cursor() : cursor() === "main" ? "main" : viewing() ?? "main"))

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

  const counts = () => {
    const { working, waiting, failed, stopped, done } = swarm()
    return [working > 0 && `${working} working`, waiting > 0 && `${waiting} waiting`, failed > 0 && `${failed} failed`, stopped > 0 && `${stopped} stopped`, done > 0 && `${done} done`]
      .filter((part) => part !== false)
      // A number and its word stay on one line.
      .map((part) => part.replace(" ", "\u00a0"))
      .join(" · ")
  }

  const onKey = (event: KeyboardEvent) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const row = byKey().get((event.target as HTMLElement).dataset.row ?? "")
    const open = foldKey(event)
    if (open !== undefined && row && (row.kind === "done" || row.under) && open !== row.open) {
      event.preventDefault()
      return props.choose(row.key, open)
    }
    const rows = [...list!.querySelectorAll<HTMLElement>("[data-row]")]
    const to = stepped(event.key, rows.indexOf(document.activeElement as HTMLElement), rows.length)
    if (to === undefined) return
    event.preventDefault()
    rows[to]?.focus()
  }

  /** By its key: the element stays while what it says changes. */
  const Row = (row: { key: string }) => {
    // One that goes is read once more before its element does.
    const line = createMemo<SwarmRow>((last) => byKey().get(row.key) ?? last, byKey().get(row.key)!)
    const agent = () => (line().kind === "agent" ? (line() as Extract<SwarmRow, { kind: "agent" }>) : undefined)
    const done = () => (line().kind === "done" ? (line() as Extract<SwarmRow, { kind: "done" }>) : undefined)
    return (
      <li data-depth={Math.min(line().depth, DEEPEST)}>
        <Switch>
          <Match when={done()}>
            {(one) => (
              <button
                type="button"
                class="swarm-done button-row"
                data-row={row.key}
                tabindex={stop() === row.key ? 0 : -1}
                aria-expanded={one().open}
                onFocus={() => setCursor(row.key)}
                onClick={() => props.choose(row.key, !one().open)}
              >
                <Chevron open={one().open} />
                {endsSay(one())}
              </button>
            )}
          </Match>
          <Match when={agent()}>
            {(one) => (
              <>
                <Show when={one().under}>
                  <button
                    type="button"
                    class="swarm-fold"
                    tabindex={-1}
                    aria-label={`${one().open ? "Hide" : "Show"} the agents of ${oneLine(one().agent.name)}`}
                    aria-expanded={one().open}
                    onClick={() => props.choose(row.key, !one().open)}
                  >
                    <Chevron open={one().open} />
                  </button>
                </Show>
                <button
                  type="button"
                  class="swarm-agent button-row"
                  data-row={row.key}
                  data-mark={one().mark}
                  data-state={wasStopped(one().agent) ? "stopped" : one().agent.state}
                  aria-current={one().agent.id === viewing() ? "true" : undefined}
                  tabindex={stop() === row.key ? 0 : -1}
                  title={oneLine(one().agent.name)}
                  onFocus={() => setCursor(row.key)}
                  onClick={() => view(one().agent.id)}
                >
                  <span class="mark" role="img" aria-label={wasStopped(one().agent) ? "stopped" : STATES[one().agent.state]} />
                  <span class="swarm-body">
                    <span class="swarm-name">{oneLine(one().agent.name) || "agent"}</span>
                    <span class="swarm-note">{noteOf(one().agent, one().under)}</span>
                    <Show when={one().under}>{(under) => <span class="swarm-under">{underSays(under())}</span>}</Show>
                  </span>
                  <span class="swarm-time">{clock((one().agent.ended_at ?? now()) - one().agent.started_at)}</span>
                </button>
              </>
            )}
          </Match>
        </Switch>
      </li>
    )
  }

  return (
    <aside class="swarm" aria-label="Agents">
      <header class="swarm-head">
        <h2>Agents</h2>
        <button type="button" class="swarm-close" aria-label="Hide the agents" title="Hide the agents" onClick={() => props.close()}>
          <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
            <path d="M2.5 2.5l7 7M9.5 2.5l-7 7" />
          </svg>
        </button>
      </header>
      <p class="swarm-counts">{counts()}</p>
      <ul class="swarm-list" ref={list} onKeyDown={onKey}>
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
            <span class="swarm-body">
              <span class="swarm-name">Main agent</span>
              <span class="swarm-note">{asks() ? "Waits for your answer" : busy() ? "Working" : "Idle"}</span>
            </span>
          </button>
        </li>
        <For each={swarm().rows.map((row) => row.key)}>{(key) => <Row key={key} />}</For>
      </ul>
    </aside>
  )
}

function Chevron(props: { open: boolean }) {
  return (
    <svg class="swarm-chevron" data-open={props.open ? "" : undefined} width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true">
      <path d="M3.5 2l3 3-3 3" />
    </svg>
  )
}
