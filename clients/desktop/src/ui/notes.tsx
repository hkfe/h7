// The short notes of the server and the plugins (intents' `notify`): over
// the foot, each until its time is over or the user closes it.

import { For } from "solid-js"

import type { App } from "../state/app"
import { straight } from "../view/unseen"
import { Icon } from "./marks"
import { read, tick } from "./watch"

export function Notes(props: { app: App }) {
  const { intents } = props.app.link
  const rev = tick(props.app.notesChanged)
  const notes = () => (rev(), intents.notes())
  return (
    <For each={notes().map((note) => note.id)}>
      {(id) => {
        const note = read(props.app.notesChanged, () => intents.notes().find((one) => one.id === id))
        return (
          <div class="ui-box note" data-level={note()?.level}>
            <span class="note-text">{straight(note()?.text ?? "")}</span>
            <button type="button" class="side-icon" aria-label="Close" title="Close" onClick={() => intents.dismiss(id)}>
              <Icon name="close" />
            </button>
          </div>
        )
      }}
    </For>
  )
}
