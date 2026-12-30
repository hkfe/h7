// The top line: the shown thread's title, which renames it (./rename.tsx).
// Its coding agent, its folder, its branch and its model are at the box under
// it (./foot.tsx). Inside a subagent it is the way back: `thread / agent`,
// and its state and the way to the next one while no sidebar has them.

import { Show } from "solid-js"

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { renames } from "../state/rename"
import { isOver } from "../state/tasks"
import { label } from "../state/threads"
import { oneLine } from "../view/unseen"
import { beside } from "./keys"
import { Icon } from "./marks"
import { ChatTitle } from "./rename"
import { agentState } from "./says"
import { SwarmButton } from "./swarm"
import { nowEvery, read } from "./watch"

export interface BarProps {
  app: App
  /** Shows the sidebar where the window is too narrow to keep it, or where the user hid it. */
  openSide: () => void
  /** It shows. */
  side: boolean
  /** The agents' sidebar (./swarm.tsx) shows. */
  swarm: boolean
  showSwarm: () => void
}

/** Only in a narrow window, or while the sidebar of a wide one is hidden (lists.css). */
function SideButton(props: { open: () => void; shown: boolean }) {
  return (
    <button type="button" class="side-open" aria-label="Threads" aria-expanded={props.shown} onClick={() => props.open()}>
      <Icon name="sidebar" />
    </button>
  )
}

export function TopBar(props: BarProps) {
  const { session } = props.app
  const info = read(session.watch, () => session.info)
  const chat = read(session.watch, () => renames(session.info))
  return (
    <header class="topbar" data-home={info() ? undefined : ""}>
      <SideButton open={props.openSide} shown={props.side} />
      <Show when={chat()} keyed fallback={<h1 class={info() ? "title" : "said"}>{info() ? label(info()!) : "Home"}</h1>}>
        {(id) => <ChatTitle app={props.app} chat={id} />}
      </Show>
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
      <Show when={!isOver(props.agent)} fallback={agentState(props.agent, 0)}>
        <Running />
      </Show>
    </span>
  )
}

/** `keyed` by its caller: `id` never changes. */
export function AgentBar(props: BarProps & { id: string; back: () => void }) {
  const { session } = props.app
  const info = read(session.watch, () => session.info)
  const agents = read(session.watch, () => session.agents)
  const agent = () => agents().find((a) => a.id === props.id)
  const starter = read(session.watch, () => session.starterOf(props.id))
  const step = (by: 1 | -1) => {
    const other = beside(agents(), props.id, by)
    if (other) session.view(other.id)
  }
  return (
    <header class="topbar" data-inside>
      <SideButton open={props.openSide} shown={props.side} />
      <button type="button" class="back" onClick={() => props.back()}>
        <Icon name="back" />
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
      <Show when={!props.swarm}>
        <Show when={agent()}>{(a) => <State agent={a()} />}</Show>
      </Show>
      <span class="topbar-end">
        <Show when={!props.swarm && agents().length > 1}>
          <span class="hints">
            <button type="button" class="key" aria-label="Previous agent" title="Previous agent" disabled={!beside(agents(), props.id, -1)} onClick={() => step(-1)}>
              [
            </button>
            <button type="button" class="key" aria-label="Next agent" title="Next agent" disabled={!beside(agents(), props.id, 1)} onClick={() => step(1)}>
              ]
            </button>
          </span>
        </Show>
        <SwarmButton app={props.app} shown={props.swarm} show={props.showSwarm} />
      </span>
    </header>
  )
}
