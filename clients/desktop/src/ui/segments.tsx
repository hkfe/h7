// The plugins' segments of one bar. `data-view` is what the smoke run
// looks for (src/smoke.ts).

import { createMemo, For, Show } from "solid-js"

import type { App } from "../state/app"
import type { Bar } from "../view/store"
import { View } from "./view"
import { tick } from "./watch"

export function Segments(props: { app: App; bar: Bar }) {
  const rev = tick(props.app.viewsWatch)
  // By id: a patch makes a new view, and its element stays.
  const ids = createMemo(() => (rev(), props.app.views.segments(props.bar).map((v) => v.view)))
  const at = (id: string) => (rev(), props.app.views.get(id))
  return (
    <div class="segments" data-bar={props.bar}>
      <For each={ids()}>
        {(id) => (
          <div class="segment" data-view={id}>
            <Show when={at(id)}>{(view) => <View view={view()} />}</Show>
          </div>
        )}
      </For>
    </div>
  )
}
