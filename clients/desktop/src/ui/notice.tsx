// A notice's words, in plain ones where the server's are not (its own open
// under them), and what clears one of the server's, at its end.

import { Show } from "solid-js"

import type { App } from "../state/app"
import { clearable, clearNotice } from "../state/notices"
import { plainNotice } from "../view/notice_words"
import { straight } from "../view/unseen"
import { Icon } from "./marks"

/** What a notice says, with what clears it. */
export function NoticeText(props: { app: App; text: string; id: string | undefined }) {
  const clear = () => <ClearNotice app={props.app} id={props.id} />
  return (
    <Show
      when={plainNotice(props.text)}
      fallback={
        <>
          {straight(props.text)}
          {clear()}
        </>
      }
    >
      {(line) => (
        <details class="notice-more">
          <summary>
            {line()}
            <span class="notice-details">Details</span>
            {clear()}
          </summary>
          <div class="notice-own">{straight(props.text)}</div>
        </details>
      )}
    </Show>
  )
}

function ClearNotice(props: { app: App; id: string | undefined }) {
  return (
    <Show when={clearable(props.id) && props.id}>
      {(id) => (
        <button type="button" class="notice-clear" data-copy="none" aria-label="Clear this notice" title="Clear" onClick={(event) => {
            // Not a press on the line it stands on, which opens the details.
            event.preventDefault()
            void clearNotice(props.app, id())
          }}>
          <Icon name="close" small />
        </button>
      )}
    </Show>
  )
}
