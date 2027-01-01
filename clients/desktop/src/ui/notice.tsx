// A notice's words, in plain ones where the server's are not (its own open
// under them), and what clears one of the server's, at its end.

import { For, Show } from "solid-js"

import type { ShownProblem } from "../model"
import type { App } from "../state/app"
import { clearable, clearNotice } from "../state/notices"
import { plainNotice } from "../view/notice_words"
import { straight } from "../view/unseen"
import { Icon } from "./marks"

const REPORT = "Run h7 bug in a terminal: it writes a report for H7's maintainers"

/** What a notice says, with what clears it, its details to open, and what can be done. */
export function NoticeText(props: { app: App; text: string; id: string | undefined } & ShownProblem) {
  const clear = () => <ClearNotice app={props.app} id={props.id} />
  const plain = () => plainNotice(props.text)
  /** What opens under it: the server's own words where the line says it in plainer ones, and the fix and the cause. */
  const under = () => [...(plain() === undefined ? [] : [props.text]), ...(props.detail ? [props.detail] : [])].join("\n")
  const line = () => plain() ?? straight(props.text)
  return (
    <>
      <Show
        when={under()}
        fallback={
          <>
            {line()}
            {clear()}
          </>
        }
      >
        {(more) => (
          <details class="notice-more">
            <summary>
              {line()}
              <span class="notice-details">Details</span>
              {clear()}
            </summary>
            <div class="notice-own">{straight(more())}</div>
          </details>
        )}
      </Show>
      <Show when={props.steps?.length}>
        <div class="notice-steps" data-copy="none">
          <For each={props.steps}>
            {({ label, view }) => (
              <button type="button" onClick={() => (view ? props.app.intents.open(view) : props.app.tells.tell(REPORT, "info"))}>
                {label}
              </button>
            )}
          </For>
        </div>
      </Show>
    </>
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
