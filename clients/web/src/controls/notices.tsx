// Notices in the page's corner: the server's (a `notice` event of the open
// thread, a `notice` UI piece, a `toast` action) and the controls' own
// errors. Info and warnings go by themselves; errors stay until dismissed.
//
// While an approval or a question waits, the notices leave the corner and
// sit in the page's flow just above its card (./index.tsx): nothing a
// plugin says may cover the card's tool input or its buttons.

import { For } from "solid-js"

import type { Controls } from "./state"

const LABEL = { info: "Note", warn: "Warning", error: "Error" } as const

export function NoticeList(props: { controls: Controls; place: "corner" | "dock" }) {
  return (
    <div class="ctl-notices" data-place={props.place} aria-live="polite">
      <For each={props.controls.notices()}>
        {(notice) => (
          <div class="ctl-notice" data-level={notice.level} role={notice.level === "error" ? "alert" : "status"}>
            <span class="ctl-notice-mark" aria-label={LABEL[notice.level]} />
            <div class="ctl-notice-text">
              <For each={notice.lines}>{(line) => <p>{line}</p>}</For>
            </div>
            <button type="button" class="ctl-x" aria-label="Dismiss" onClick={() => props.controls.dismiss(notice.id)}>
              ×
            </button>
          </div>
        )}
      </For>
    </div>
  )
}
