// What the bundled plugins put on the transcript's rows (`DECORATIONS` in
// state/surfaces.ts): a card in place of a tool's line, words after a
// thought's, a sign before a row. Another plugin's is not drawn: one in
// place of a row could hide what a tool did.

import { type Accessor, createMemo, For } from "solid-js"

import type { App } from "../state/app"
import { decorates } from "../state/surfaces"
import type { DecorationView, RowDecorations } from "../view/store"
import { View } from "./view"
import { tick } from "./watch"

export interface Decor {
  replace: Accessor<DecorationView | undefined>
  label: Accessor<readonly DecorationView[]>
  gutter: Accessor<readonly DecorationView[]>
}

/** What decorates row `row` of the thread shown, a tool's or a thought's id; a thought has none while it streams. Each view stays the same object until it changes. */
export function decorOf(app: App, row: () => string | undefined): Decor {
  const rev = tick(app.viewsWatch)
  const on = (): RowDecorations | undefined => {
    rev()
    const thread = app.session.info?.session_id
    const id = row()
    return thread === undefined || id === undefined ? undefined : app.views.decorations(thread).get(id)
  }
  const several = (place: "label" | "gutter") =>
    createMemo<readonly DecorationView[]>(() => on()?.[place].filter(decorates) ?? [], [], { equals: (a, b) => a.length === b.length && a.every((view, i) => view === b[i]) })
  return {
    replace: createMemo(() => {
      const view = on()?.replace
      return view && decorates(view) ? view : undefined
    }),
    label: several("label"),
    gutter: several("gutter"),
  }
}

/** The words after a row's own. The copy of a thread has the row as the app writes it. */
export function Label(props: { views: readonly DecorationView[] }) {
  return (
    <For each={props.views.map(({ view }) => view)}>
      {(id) => {
        const view = createMemo<DecorationView>((was) => props.views.find((one) => one.view === id) ?? was!)
        return (
          <span class="decor-label" data-copy="none" data-view={id}>
            <View view={view()} />
          </span>
        )
      }}
    </For>
  )
}

/** A sign before a row; pressed, its plugin says why it is there. */
export function Gutter(props: { app: App; views: readonly DecorationView[] }) {
  return (
    <For each={props.views.map(({ view }) => view)}>
      {(id) => {
        const view = createMemo<DecorationView>((was) => props.views.find((one) => one.view === id) ?? was!)
        return (
          <button type="button" class="decor-gutter" data-copy="none" data-view={id} aria-label="Why this was asked or refused" title="Why this was asked or refused" onClick={() => props.app.surfaces.activate(id)}>
            <View view={view()} />
          </button>
        )
      }}
    </For>
  )
}
