// Where `app.tells` shows: right above the foot, whose card is never covered.

import { Show } from "solid-js"

import type { Tells } from "../state/tells"
import { straight } from "../view/unseen"
import { read } from "./watch"

export function TellLine(props: { tells: Tells }) {
  const now = read(props.tells.watch, () => props.tells.now)
  return (
    // Always there, or a screen reader would not hear it change.
    <div class="tell" role="status">
      <Show when={now()} keyed>
        {(tell) => <span data-level={tell.level}>{straight(tell.text)}</span>}
      </Show>
    </div>
  )
}
