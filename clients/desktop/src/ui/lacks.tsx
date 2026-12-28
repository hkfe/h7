// Says what went wrong when the app started the server: a program H7 needs
// was not found, or the login shell did not say what it sets. No chat could
// start, or one without the user's keys, and its error would come only then.

import { Show } from "solid-js"

import type { Start } from "../state/start"
import { read } from "./watch"

export function Lacks(props: { start: Start }) {
  const lacks = read(props.start.watch, () => props.start.lacks)
  return (
    <Show when={lacks().length > 0}>
      <div class="lacks" role="alert">
        <Show when={lacks().includes("claude")} fallback={<SilentShell />}>
          <p>
            Claude Code was not found, so no chat can run on it. Install it from claude.com/claude-code, run <code>claude</code> once in a terminal to sign in, then write your
            message here. If it is still not found, name its program in the file <code>config.toml</code> in H7's folder, <code>.h7</code> in your home folder, on two lines:{" "}
            <code>[backends.claude]</code> and <code>program = '/path/to/claude'</code>.
          </p>
        </Show>
        <button type="button" class="button" onClick={() => props.start.dismissLacks()}>
          Dismiss
        </button>
      </div>
    </Show>
  )
}

function SilentShell() {
  return (
    <p>
      Your login shell did not answer in time, so H7 started without what it sets: API keys, a proxy, or the folder <code>claude</code> is in may be missing. To try again, close
      this window, run <code>h7 stop</code> in a terminal once no chat is working, and open H7 again. If it keeps happening, look for something slow in your shell's start files,
      such as <code>.zshrc</code>.
    </p>
  )
}
