// A subagent's page: what it was asked, how far it is, and its transcript,
// read-only.

import { createMemo, For, Show } from "solid-js"

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { taskList, wasStopped } from "../state/tasks"
import { oneLine, straight } from "../view/unseen"
import { tokens } from "../view/words"
import { type Todo, TodoLine } from "./tasks"
import { TranscriptView } from "./transcript"
import { read } from "./watch"

/** `14 tools · 8.2k tokens · 3/14 todos`: what is not known, or nothing yet, is left out. */
export function agentCounts(agent: Agent): string {
  const { done, all } = taskList(agent.todos, [])
  return [
    agent.tools > 0 && `${agent.tools} tool${agent.tools === 1 ? "" : "s"}`,
    agent.tokens > 0 && `${tokens(agent.tokens)} tokens`,
    all > 0 && (done === all ? "all done" : `${done}/${all} todos`),
  ]
    .filter(Boolean)
    .join(" · ")
}

/** Its counts, its todos and, once it ended, what came of it. */
function Facts(props: { agent: Agent }) {
  const counts = () => agentCounts(props.agent)
  const todos = createMemo(() => taskList(props.agent.todos, []).rows.filter((row): row is Todo => row.kind === "todo"))
  // The server cuts it: the whole of it is the last answer below.
  const result = () => (props.agent.ended_at === undefined ? "" : oneLine(props.agent.result ?? "").trim())
  return (
    <Show when={counts() || result()}>
      <div class="agent-facts">
        <Show when={counts()}>
          <p>{counts()}</p>
        </Show>
        <Show when={todos().length > 0}>
          <ul class="tasks" aria-label="Its todos">
            <For each={todos()}>
              {(todo) => (
                <li>
                  <TodoLine todo={todo} />
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={result()}>
          <p class="agent-result" data-state={wasStopped(props.agent) ? "stopped" : props.agent.state}>
            <b>{wasStopped(props.agent) ? "Stopped" : props.agent.state === "failed" ? "Failed" : "Result"}</b> {result()}
          </p>
        </Show>
      </div>
    </Show>
  )
}

/** What it was asked, by the main agent or the subagent that started it, and how far it is. */
export function Brief(props: { app: App; id: string }) {
  const { session } = props.app
  const agents = read(session.watch, () => session.agents)
  const agent = createMemo(() => agents().find((a) => a.id === props.id))
  const task = read(session.watch, () => session.agentBrief(props.id))
  const starter = read(session.watch, () => session.starterOf(props.id))
  return (
    <div class="brief">
      <b>
        Task from {starter() ? oneLine(starter()!.name) : "h7"}
        <Show when={agent()}>{(a) => `, agent ${a().n} of ${agents().length}`}</Show>
      </b>
      <p>{straight(task() || agent()?.name || "")}</p>
      <Show when={agent()}>{(a) => <Facts agent={a()} />}</Show>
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
