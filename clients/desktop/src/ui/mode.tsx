// The thread's mode at the foot: a button with a menu of those that the app
// may set. A thread without approvals shows so, and can be taken out of it.
// The TUI has no key for it, and here shift+tab moves the focus.

import { createEffect, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import { type Mode, MODES } from "../state/asks"
import { modeName } from "../view/words"
import { Icon } from "./marks"
import { MenuButton } from "./menu"
import { MODE_MEANS, modeSays } from "./says"
import { read } from "./watch"

/** How long it says why the mode did not change. */
const SAID_MS = 10_000

export function ModeButton(props: { app: App; mode: string }) {
  const { app } = props
  const { asks, session } = app
  const change = read(asks.watch, () => asks.mode)
  const status = read(app.watch, () => app.status)
  const thread = read(session.watch, () => session.info?.session_id)
  const items = () => MODES.map((mode) => ({ id: mode, label: modeName(mode), note: MODE_MEANS[mode], current: props.mode === mode }))
  createEffect(() => {
    if (!change().said) return
    const timer = setTimeout(() => asks.dismissMode(), SAID_MS)
    onCleanup(() => clearTimeout(timer))
  })
  return (
    <>
      {/* Keyed: a menu opened for one thread must not set the mode of the next. */}
      <Show when={thread()} keyed>
        <MenuButton
          class="mode"
          title="Mode"
          label={`Mode: ${modeName(props.mode)}`}
          items={items()}
          off={status() !== "connected" || change().stage !== "open"}
          opened={() => asks.dismissMode()}
          asked={app.modeAsked}
          choose={(id) => asks.setMode(id as Mode)}
        >
          {/* The usual one goes without saying. */}
          <Show when={props.mode !== "default"} fallback={<Icon name="mode" />}>
            {modeName(props.mode)}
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
