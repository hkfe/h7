// Over the message box: the context that plugins added to the thread's next
// message (H7 0.6). A press on one shows what is in it, the cross takes it off.

import { createMemo, createSignal, For, Show } from "solid-js"

import type { App } from "../state/app"
import { oneLine } from "../view/unseen"
import { Icon, Revealed } from "./marks"
import { read } from "./watch"

export function ContextChips(props: { app: App }) {
  const { facts } = props.app
  const chips = read(facts.watch, () => facts.chips)
  const [open, setOpen] = createSignal<string>()
  /** None once it was sent or taken off. */
  const shown = createMemo(() => chips().find(({ id }) => id === open()))
  const nameOf = (title: string) => oneLine(title) || "context"
  return (
    <Show when={chips().length > 0}>
      <Show when={shown()}>
        {(chip) => (
          <div class="chip-body" tabindex="0" role="group" aria-label={`In ${nameOf(chip().title)}`}>
            <Revealed text={chip().body} />
          </div>
        )}
      </Show>
      <ul class="chips" aria-label="Goes with your next message">
        <For each={chips()}>
          {(chip) => (
            <li class="chip" data-kind="context">
              <button type="button" class="chip-open" aria-expanded={shown() === chip} title="Goes with your next message" onClick={() => setOpen(shown() === chip ? undefined : chip.id)}>
                {nameOf(chip.title)}
              </button>
              <button type="button" aria-label={`Remove ${nameOf(chip.title)}`} title="Remove" onClick={() => void facts.remove(chip)}>
                <Icon name="close" small />
              </button>
            </li>
          )}
        </For>
      </ul>
    </Show>
  )
}
