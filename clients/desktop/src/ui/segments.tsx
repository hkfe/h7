// The plugins' segments of one bar. `data-view` is what the smoke run
// looks for (src/smoke.ts).

import { createMemo, For, Show } from "solid-js"

import type { App } from "../state/app"
import { shortened, withoutModel } from "../view/status"
import type { Bar } from "../view/store"
import { View } from "./view"
import { read, tick } from "./watch"

/** `most`: with little room, of how many parts the status line is, without its bar. */
export function Segments(props: { app: App; bar: Bar; most?: number }) {
  const rev = tick(props.app.viewsWatch)
  const { session } = props.app
  const info = read(session.watch, () => session.info)
  // By id: a patch makes a new view, and its element stays.
  const ids = createMemo(() => (rev(), props.app.views.segments(props.bar).map((v) => v.view)))
  return (
    <div class="segments" data-bar={props.bar}>
      <For each={ids()}>
        {(id) => {
          const whole = () => (rev(), props.app.views.get(id))
          /** What is left of the status line; none when the model is all it says, or no thread shows. */
          const rest = createMemo(() => {
            const view = whole()
            if (!view || !id.startsWith("status/")) return view
            // It is of a thread: with none it is left from the last one.
            if (!info()) return undefined
            const own = withoutModel(view.tree, info()?.model, info()?.effort)
            const tree = own && props.most !== undefined ? shortened(own, props.most) : own
            return tree === view.tree ? view : tree && { ...view, tree }
          })
          return (
            <div class="segment" data-view={id} hidden={rest() === undefined}>
              <Show when={rest() ?? whole()}>{(view) => <View view={view()} />}</Show>
            </div>
          )
        }}
      </For>
    </div>
  )
}
