// The list of keys (`?`, F1): `SHORTCUTS` of ./keys.ts, as the TUI's `?` box.

import { For, Show } from "solid-js"

import { closesShortcuts, keyNames, MAC, SHORTCUTS } from "./keys"
import { Key } from "./marks"
import { Panel } from "./panel"

export function Shortcuts(props: { close: () => void }) {
  return (
    <Panel
      title="Keys"
      closes={closesShortcuts}
      close={props.close}
      foot={
        <>
          {/* The plugins' bars name it so. */}
          <Show when={MAC}>
            <span class="hints">ctrl does the same as cmd here</span>
          </Show>
          <span class="hints">
            <Key name="esc" /> close
          </span>
        </>
      }
    >
      <dl class="shortcuts">
        <For each={SHORTCUTS.filter((row) => keyNames(row, MAC).length > 0)}>
          {(row) => (
            <div>
              <dt>
                <For each={keyNames(row, MAC)}>{(key) => <Key name={key} />}</For>
              </dt>
              <dd>{row.what}</dd>
            </div>
          )}
        </For>
      </dl>
    </Panel>
  )
}
