// The title of the chat shown: pressed, it is a field with the name selected.
// Enter or leaving it saves, Esc does not (../state/rename.ts).

import { createEffect, on, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import { MAX_NAME, Rename } from "../state/rename"
import { composes, typesIn } from "./keys"
import { giveBack } from "./panel"
import { read } from "./watch"

/** `keyed` by its caller: `chat` never changes. */
export function ChatTitle(props: { app: App; chat: string }) {
  const rename = new Rename(props.app, props.chat)
  const shown = read(rename.watch, () => rename.shown)
  const draft = read(rename.watch, () => rename.draft)
  const open = () => draft() !== undefined
  let button: HTMLButtonElement | undefined
  let field: HTMLInputElement | undefined
  /** What had the keys before; the title itself when a key pressed it. */
  let before: Element | null = null
  let fromTitle = false

  const press = () => {
    before = document.activeElement
    fromTitle = before === button
    rename.open()
    field!.focus()
    // Backward: of a long name the start stays in sight.
    field!.setSelectionRange(0, field!.value.length, "backward")
  }
  // Asked for elsewhere in the window.
  onCleanup(props.app.renameAsked.on(() => !open() && press()))
  const back = () => (fromTitle ? button?.focus() : giveBack(before))
  const onKey = (event: KeyboardEvent) => {
    if (composes(event)) return
    if (event.key === "Enter") void rename.save(field!.value)
    else if (event.key === "Escape") rename.cancel()
    else return
    // Esc would go on to stop the turn.
    event.preventDefault()
    back()
  }
  // Refused: the words are back, and the keys, unless the user writes elsewhere or answers a card.
  createEffect(
    on(
      open,
      (now) => {
        const at = document.activeElement
        if (now && at !== field && !typesIn(at) && !at?.closest(".card")) field!.focus()
      },
      { defer: true },
    ),
  )
  onCleanup(() => rename.leave(open() ? field!.value : undefined))

  return (
    <h1 class="title" data-renames="">
      <Show
        when={open()}
        fallback={
          <button type="button" class="title-name" title="Rename" ref={button} onClick={press}>
            {shown()}
          </button>
        }
      >
        <input
          class="title-field"
          aria-label="Name of this chat"
          value={draft()}
          maxlength={MAX_NAME}
          autocomplete="off"
          spellcheck={false}
          ref={field}
          onKeyDown={onKey}
          // Another window took the keys: the field still has them in this one.
          onFocusOut={() => document.activeElement !== field && void rename.save(field!.value)}
        />
      </Show>
    </h1>
  )
}
