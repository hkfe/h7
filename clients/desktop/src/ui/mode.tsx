// The thread's mode at the foot: a button with a menu of those that the app
// may set. A thread without approvals shows so, and can be taken out of it.
// The TUI has no key for it, and here shift+tab moves the focus. On H7 0.6
// the modes, their names and what they mean are the server's (the catalog);
// a model with no modes has no button.

import { createEffect, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import { MODES } from "../state/asks"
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
  const listed = read(asks.watch, () => asks.catalogModes())
  /** The mode shown: the catalog's on 0.6. */
  const mode = () => {
    const modes = listed()
    return modes ? modes.current : props.mode
  }
  const nameOf = (value: string | undefined) => {
    const modes = listed()
    return modes ? (modes.choices.find((c) => c.value === value)?.label ?? value ?? "") : modeName(value)
  }
  const items = () => {
    const modes = listed()
    if (modes) return modes.choices.map((c) => ({ id: c.value, label: c.label, note: c.help, current: c.value === modes.current }))
    return MODES.map((one) => ({ id: one, label: modeName(one), note: MODE_MEANS[one], current: props.mode === one }))
  }
  createEffect(() => {
    if (!change().said) return
    const timer = setTimeout(() => asks.dismissMode(), SAID_MS)
    onCleanup(() => clearTimeout(timer))
  })
  return (
    <>
      {/* Keyed: a menu opened for one thread must not set the mode of the next. */}
      <Show when={thread() && (listed()?.choices.length ?? 1) > 0 ? thread() : undefined} keyed>
        <MenuButton
          class="mode"
          title="Mode"
          label={`Mode: ${nameOf(mode())}`}
          items={items()}
          off={status() !== "connected" || change().stage !== "open"}
          opened={() => asks.dismissMode()}
          asked={app.modeAsked}
          choose={(id) => asks.setMode(id)}
        >
          {/* The usual one goes without saying. */}
          <Show when={mode() !== "default"} fallback={<Icon name="mode" />}>
            {nameOf(mode())}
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
