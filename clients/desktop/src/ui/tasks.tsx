// The task list (ctrl+t): `state/tasks.ts` as a dialog over the thread, as
// the agents plugin's plan in the terminal. The todos are only read; Up and
// Down go over the subagents under them, and Enter opens one's page.

import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"

import type { Agent } from "../protocol"
import type { App } from "../state/app"
import { type TaskRow, taskList, wasStopped } from "../state/tasks"
import { oneLine } from "../view/unseen"
import { ago } from "../view/words"
import { closesTasks } from "./keys"
import { Key } from "./marks"
import { Panel } from "./panel"
import { nowEvery, read } from "./watch"

export type Todo = Extract<TaskRow, { kind: "todo" }>
type AgentRow = Extract<TaskRow, { kind: "agent" }>

/** Each todo's sign, and what it says to a screen reader. */
const SIGNS: Record<Todo["status"], [sign: string, says: string]> = {
  completed: ["✓", "done"],
  in_progress: ["◆", "in progress"],
  pending: ["○", "to do"],
}

/** A todo's line, here and on a subagent's page. */
export function TodoLine(props: { todo: Todo }) {
  return (
    <p class="task-todo" data-copy="line" data-status={props.todo.status}>
      <span class="task-sign" role="img" aria-label={SIGNS[props.todo.status][1]}>
        {SIGNS[props.todo.status][0]}
      </span>
      <span>{oneLine(props.todo.text)}</span>
    </p>
  )
}

const STATES: Record<Agent["state"], string> = { running: "working", waiting: "needs you", done: "done", failed: "failed" }

/** What stands at the end of a subagent's row: `asks`, `4m ago`, `failed`. */
function endOf(agent: Agent, now: number): string {
  if (wasStopped(agent)) return "stopped"
  if (agent.state === "done" || agent.state === "failed") return agent.state
  if (agent.started_at === 0) return agent.state === "waiting" ? "asks" : ""
  const since = ago(agent.started_at, now).replace(/^\d.*/, "$& ago")
  return agent.state === "waiting" ? `asks, ${since}` : since
}

export interface TaskPanelProps {
  app: App
  close: () => void
  /** The subagent the keys start on: Esc on its page came back here. */
  at?: string
  /** The page of subagent `id` is about to open from here. */
  opens: (id: string) => void
}

export function TaskPanel(props: TaskPanelProps) {
  const { session } = props.app
  let box!: HTMLDivElement
  const todos = read(session.watch, () => session.todos)
  const agents = read(session.watch, () => session.agents)
  const viewing = read(session.watch, () => session.viewing)
  const now = nowEvery(10_000)
  /** The subagents' buttons, by row. */
  const buttons = new Map<string, HTMLButtonElement>()
  const inRows = () => box?.contains(document.activeElement) ?? false
  let wasInRows = false
  const list = createMemo(() => {
    // Before the rows move: one that moves or goes loses the focus.
    wasInRows = inRows()
    return taskList(todos(), agents())
  })
  const byKey = createMemo(() => new Map(list().rows.map((row) => [row.key, row])))
  const stops = createMemo(() => list().rows.filter((row) => row.kind === "agent").map((row) => row.key))
  /** The row the keys are on, or were last. */
  const [cursor, setCursor] = createSignal<string | undefined>(props.at && `a:${props.at}`)
  const stop = createMemo(() => stops().find((key) => key === cursor()) ?? stops()[0])

  createEffect(
    on(list, () => {
      if (!wasInRows || inRows()) return
      const row = buttons.get(stop() ?? "")
      ;(row ?? box.closest<HTMLElement>("[role=dialog]"))?.focus({ preventScroll: true })
    }),
  )

  const count = () => {
    const { done, all } = list()
    if (all === 0) return undefined
    return done === all ? "all done" : `${done}/${all} done`
  }
  const open = (id: string) => {
    props.close()
    props.opens(id)
    session.view(id)
  }
  const onKey = (event: KeyboardEvent) => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
    const step = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0
    if (step === 0) return
    const at = inRows() ? stops().indexOf(stop()!) + step : step > 0 ? 0 : -1
    const next = buttons.get(stops()[at] ?? "")
    // Past the last one the panel scrolls: there may be more todos.
    if (!next) return
    event.preventDefault()
    next.focus()
  }

  /** One line, by its key: the element stays while what it says changes. */
  const Row = (row: { key: string }) => {
    // A line that goes is read once more before its element does.
    const line = createMemo<TaskRow>((last) => byKey().get(row.key) ?? last, byKey().get(row.key)!)
    const todo = () => (line().kind === "todo" ? (line() as Todo) : undefined)
    const agent = () => (line().kind === "agent" ? (line() as AgentRow) : undefined)
    onCleanup(() => buttons.delete(row.key))
    return (
      <li>
        <Switch fallback={<p class="task-others">other agents</p>}>
          <Match when={todo()}>
            {(one) => <TodoLine todo={one()} />}
          </Match>
          <Match when={agent()}>
            {(one) => (
              <button
                type="button"
                class="task-agent button-row"
                ref={(element) => buttons.set(row.key, element)}
                data-mark={one().mark}
                aria-current={one().agent.id === viewing() ? "true" : undefined}
                tabindex={stop() === row.key ? 0 : -1}
                onFocus={() => setCursor(row.key)}
                onClick={() => open(one().agent.id)}
              >
                <span class="mark" role="img" aria-label={STATES[one().agent.state]} />
                <span class="task-name">{oneLine(one().agent.name) || "agent"}</span>
                <span class="task-end" data-state={one().agent.state}>
                  {endOf(one().agent, now())}
                </span>
              </button>
            )}
          </Match>
        </Switch>
      </li>
    )
  }

  return (
    <Panel
      title="Tasks"
      note={count()}
      closes={closesTasks}
      close={props.close}
      onKey={onKey}
      first={() => (props.at === undefined ? undefined : buttons.get(`a:${props.at}`))}
      foot={
        <>
          <Show when={stops().length > 0}>
            <span class="hints">
              <Key name="up" /> <Key name="down" /> an agent
            </span>
            <span class="hints">
              <Key name="enter" /> open it
            </span>
          </Show>
          <span class="hints">
            <Key name="esc" /> close
          </span>
        </>
      }
    >
      <div ref={box}>
        <Show when={list().rows.length > 0} fallback={<p class="quiet">No plan yet</p>}>
          <ul class="tasks">
            <For each={list().rows.map((row) => row.key)}>{(key) => <Row key={key} />}</For>
          </ul>
        </Show>
      </div>
    </Panel>
  )
}
