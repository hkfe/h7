// What clears a notice of the server's, at its end.

import { Show } from "solid-js"

import type { App } from "../state/app"
import { clearable, clearNotice } from "../state/notices"
import { Icon } from "./marks"

export function ClearNotice(props: { app: App; id: string | undefined }) {
  return (
    <Show when={clearable(props.id) && props.id}>
      {(id) => (
        <button type="button" class="notice-clear" data-copy="none" aria-label="Clear this notice" title="Clear" onClick={() => void clearNotice(props.app, id())}>
          <Icon name="close" small />
        </button>
      )}
    </Show>
  )
}
