// The top line: the shown thread's title and its agent; its folder, its
// branch and its model are at the box under it (./foot.tsx). Inside a subagent it is the way back:
// `← thread / agent`, its state, and how many wait for you.

import { Show } from "solid-js"

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { backendName, label } from "../state/threads"
import { oneLine } from "../view/unseen"
import { beside } from "./keys"
import { Backend, Key } from "./marks"
import { agentState } from "./says"
import { SwarmButton } from "./swarm"
import { nowEvery, read } from "./watch"

export interface BarProps {
  app: App
  /** Shows the sidebar where the window is too narrow to keep it. */
  openSide: () => void
  /** It shows. */
  side: boolean
  /** The agents' sidebar (./swarm.tsx) shows. */
  swarm: boolean
  showSwarm: () => void
}

/** Only in a narrow window (style.css): the sidebar is always there in a wide one. */
function SideButton(props: { open: () => void; shown: boolean }) {
  return (
    <button type="button" class="side-open" aria-label="Threads" aria-expanded={props.shown} onClick={() => props.open()}>
      <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true">
        <path d="M2 3.5h10M2 7h10M2 10.5h10" />
      </svg>
    </button>
  )
}

export function TopBar(props: BarProps) {
  const info = read(props.app.session.watch, () => props.app.session.info)
  return (
    <header class="topbar">
      <SideButton open={props.openSide} shown={props.side} />
      <h1 class="title">{info() ? label(info()!) : "Home"}</h1>
      <Backend name={info() ? backendName(info()!) : ""} />
      <span class="topbar-end">
        <SwarmButton app={props.app} shown={props.swarm} show={props.showSwarm} />
      </span>
    </header>
  )
}

/** Its state and time; the clock runs only while the agent does. */
function State(props: { agent: Agent }) {
  const Running = () => {
    const now = nowEvery()
    return <>{agentState(props.agent, now())}</>
  }
  return (
    <span class="agent-state">
      <Show when={props.agent.ended_at === undefined} fallback={agentState(props.agent, 0)}>
        <Running />
      </Show>
    </span>
  )
}

/** `keyed` by its caller: `id` never changes. */
export function AgentBar(props: BarProps & { id: string }) {
  const { session } = props.app
  const info = read(session.watch, () => session.info)
  const agents = read(session.watch, () => session.agents)
  const agent = () => agents().find((a) => a.id === props.id)
  const starter = read(session.watch, () => session.starterOf(props.id))
  const waiting = () => agents().filter((a) => a.state === "waiting").length
  const step = (by: 1 | -1) => {
    const other = beside(agents(), props.id, by)
    if (other) session.view(other.id)
  }
  return (
    <header class="topbar" data-inside>
      <SideButton open={props.openSide} shown={props.side} />
      <button type="button" class="back" onClick={() => session.view(undefined)}>
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
          <path d="M12 7H2.5M6 3 2 7l4 4" />
        </svg>
        <span>{info() ? label(info()!) : "Main chat"}</span>
      </button>
      <span class="slash">/</span>
      {/* One in a swarm of another's: the way to that one. */}
      <Show when={starter()}>
        {(by) => (
          <>
            <button type="button" class="back starter" onClick={() => session.view(by().id)}>
              <span>{oneLine(by().name) || "agent"}</span>
            </button>
            <span class="slash">/</span>
          </>
        )}
      </Show>
      <h1 class="title">{oneLine(agent()?.name ?? "agent")}</h1>
      <Show when={agent()}>
        {(a) => (
          <>
            <span class="agent-n">{`agent ${a().n}/${agents().length}`}</span>
            <State agent={a()} />
          </>
        )}
      </Show>
      <span class="topbar-end">
        <Show when={waiting() > 0}>
          <span class="waiting">{waiting()} waiting</span>
        </Show>
        <Show when={agents().length > 1}>
          <span class="hints">
            <button type="button" class="key" aria-label="Previous agent" disabled={!beside(agents(), props.id, -1)} onClick={() => step(-1)}>
              [
            </button>
            <button type="button" class="key" aria-label="Next agent" disabled={!beside(agents(), props.id, 1)} onClick={() => step(1)}>
              ]
            </button>
            <span>other agents</span>
          </span>
        </Show>
        <span class="hints">
          <Key name="esc" />
          <span>back</span>
        </span>
        <SwarmButton app={props.app} shown={props.swarm} show={props.showSwarm} />
      </span>
    </header>
  )
}
