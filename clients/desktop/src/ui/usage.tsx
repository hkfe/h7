// In the line under the message box on H7 0.6: how much of the plan's
// limits is used, or that no turn is taken until one resets, and what waits
// on the server's own limits.

import { createMemo, For, Show } from "solid-js"

import type { App } from "../state/app"
import { limitParts } from "../state/facts"
import { nowEvery, read } from "./watch"

/** `short`: little room, so only what holds the thread up is said. */
export function Usage(props: { app: App; short: boolean }) {
  const { facts } = props.app
  const limits = read(facts.watch, () => facts.limits)
  const waits = read(facts.watch, () => facts.waits)
  const now = nowEvery(30_000)
  const parts = createMemo(() => limitParts(limits(), now()))
  const shown = () => (props.short && !limits()?.limited ? [] : parts())
  return (
    <>
      <Show when={waits() > 0}>
        <span class="usage" title="H7 holds these back until a limit lets them go; nothing was refused">
          {waits()} waiting on limits
        </span>
      </Show>
      <Show when={shown().length > 0}>
        <span class="usage" title={limits()?.limited ? "The plan's limit is reached: the agent answers again after the reset" : "How much of the plan's 5-hour and weekly limits is used"}>
          <For each={shown()}>{(part) => <span data-level={part.level}>{part.text}</span>}</For>
        </span>
      </Show>
    </>
  )
}
