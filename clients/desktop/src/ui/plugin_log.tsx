// A plugin's log over the thread, when its plugin or the server asks for it
// (an intent, src/state/intents.ts): the lines `/plugin log` prints.

import { Show } from "solid-js"

import type { App } from "../state/app"
import { Key } from "./marks"
import { Panel } from "./panel"
import { read } from "./watch"

export function PluginLog(props: { app: App; close: () => void }) {
  const log = read(props.app.intents.watch, () => props.app.intents.log)
  return (
    <Panel
      title={`Log of ${log()?.plugin ?? ""}`}
      closes={(event) => event.key === "Escape"}
      close={props.close}
      foot={
        <span class="hints">
          <Key name="esc" /> close
        </span>
      }
    >
      <Show when={log()?.problem === undefined} fallback={<p role="alert">Could not read it: {log()?.problem}</p>}>
        <Show when={log()?.text !== undefined} fallback={<p role="status">Reading it</p>}>
          <pre class="plugin-log">{log()?.text || "It says nothing yet."}</pre>
        </Show>
      </Show>
    </Panel>
  )
}
