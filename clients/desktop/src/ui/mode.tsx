// The thread's mode at the foot: a button with a menu of those that the app
// may set. A thread without approvals shows so, and can be taken out of it.
// The TUI has no key for it, and here shift+tab moves the focus. The modes,
// their names and what they mean are the server's (the catalog); a model
// with no modes has no button.

import { createEffect, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import { Icon } from "./marks"
import { MenuButton } from "./menu"
import { modeSays } from "./says"
import { read } from "./watch"

/** How long it says why the mode did not change. */
const SAID_MS = 10_000

export function ModeButton(props: { app: App }) {
  const { app } = props
  const { asks, session } = app
  const change = read(asks.watch, () => asks.mode)
  const status = read(app.watch, () => app.status)
  const thread = read(session.watch, () => session.info?.session_id)
  const modes = read(asks.watch, () => asks.modes())
  const mode = () => modes().current
  const name = () => modes().choices.find((c) => c.value === mode())?.label ?? mode() ?? ""
  const items = () => modes().choices.map((c) => ({ id: c.value, label: c.label, note: c.help, current: c.value === mode() }))
  createEffect(() => {
    if (!change().said) return
    const timer = setTimeout(() => asks.dismissMode(), SAID_MS)
    onCleanup(() => clearTimeout(timer))
  })
  return (
    <>
      {/* Keyed: a menu opened for one thread must not set the mode of the next. */}
      <Show when={modes().choices.length > 0 ? thread() : undefined} keyed>
        <MenuButton
          class="mode"
          title="Mode"
          label={`Mode: ${name()}`}
          items={items()}
          off={status() !== "connected" || change().stage !== "open"}
          opened={() => asks.dismissMode()}
          asked={app.modeAsked}
          choose={(id) => asks.setMode(id)}
        >
          {/* The usual one goes without saying. */}
          <Show when={mode() !== "default"} fallback={<Icon name="mode" />}>
            {name()}
            <Icon name="fold" small />
          </Show>
        </MenuButton>
      </Show>
      {/* Always there, or a screen reader would not hear it change. */}
      <span class="mode-said" role="status">
        {modeSays(change())}
      </span>
    </>
  )
}
