// Lane W2 (conversation): the thread list, the transcript and the
// composer. The shell (../shell/App.tsx) places these three; everything
// behind them lives in this folder. These are the scaffold's empty states.

import "./conversation.css"

import { Show } from "solid-js"

import { useCore } from "../core/store"

/** The sidebar's list of threads. */
export function ThreadList() {
  const core = useCore()
  return (
    <Show when={core.sessions().length > 0} fallback={<p class="conv-empty">No chats yet</p>}>
      <ul class="conv-threads">{/* W2 */}</ul>
    </Show>
  )
}

/** The open thread's messages and tool calls. */
export function Transcript() {
  const core = useCore()
  return (
    <div class="conv-transcript">
      <div class="conv-start">
        <h1>Start a chat</h1>
        <p>
          Claude Code works in <code>{core.info()?.cwd ?? "this folder"}</code>.
        </p>
      </div>
    </div>
  )
}

/** Where messages are written. */
export function Composer() {
  return (
    <form class="conv-composer" onSubmit={(e) => e.preventDefault()}>
      <textarea rows="1" placeholder="Message Claude" aria-label="Message" disabled />
      <button type="submit" disabled>
        Send
      </button>
    </form>
  )
}
