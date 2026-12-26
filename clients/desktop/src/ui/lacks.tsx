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
          Claude Code was not found, so no chat can run on it. Install it from claude.com/claude-code, run <code>claude</code> once in a terminal to sign in, then write your
          message here. If it is still not found, name its program in the file <code>config.toml</code> in H7's folder, <code>.h7</code> in your home folder, on two lines:{" "}
          <code>[backends.claude]</code> and <code>program = '/path/to/claude'</code>.
        </p>
        <button type="button" class="button" onClick={() => props.start.dismissLacks()}>
          Dismiss
        </button>
      </div>
    </Show>
  )
}
