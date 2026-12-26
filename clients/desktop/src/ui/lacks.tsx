// Says that a program H7 needs was not found when the app started the
// server: no chat could start, and its error would come only then.

import { Show } from "solid-js"

import type { Start } from "../state/start"
import { read } from "./watch"

export function Lacks(props: { start: Start }) {
  const lacks = read(props.start.watch, () => props.start.lacks)
  return (
    <Show when={lacks().includes("claude")}>
      <div class="lacks" role="alert">
        <p>
          Claude Code was not found, so no chat can run on it. Install it, or name its program on the first line of H7's <code>config.toml</code>, as in{" "}
          <code>claude = '/path/to/claude'</code>. Then run <code>h7 stop</code> in a terminal and open H7 again.
        </p>
        <button type="button" class="button" onClick={() => props.start.dismissLacks()}>
          Dismiss
        </button>
      </div>
    </Show>
  )
}
