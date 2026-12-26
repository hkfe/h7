// A subagent's page: what it was asked, and its transcript, read-only.

import { Show } from "solid-js"

import type { App } from "../state/app"
import { straight } from "../view/unseen"
import { TranscriptView } from "./transcript"
import { read } from "./watch"

/** What the main chat asked of it. */
function Brief(props: { app: App; id: string }) {
  const { session } = props.app
  const agents = read(session.watch, () => session.agents)
  const agent = () => agents().find((a) => a.id === props.id)
  const task = read(session.watch, () => session.agentBrief(props.id))
  return (
    <div class="brief">
      <b>
        Task from h7
        <Show when={agent()}>{(a) => `, agent ${a().n} of ${agents().length}`}</Show>
      </b>
      <p>{straight(task() || agent()?.name || "")}</p>
    </div>
  )
}

/** `keyed` by its caller: `id` never changes. */
export function AgentView(props: { app: App; id: string }) {
  const { app, id } = props
  const page = read(app.session.watch, () => app.session.agentPage(id))
  return (
    <Show when={page()} keyed>
      {(shown) => <TranscriptView app={app} page={shown} agent={id} top={<Brief app={app} id={id} />} />}
    </Show>
  )
}
