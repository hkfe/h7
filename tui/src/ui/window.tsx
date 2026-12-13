// The full-screen window: the frame from `screen`, drawn with OpenTUI. It
// redraws on every change and on resize, and runs a frame clock (about
// 60 fps) only while something moves: the spinner, a streamed answer
// catching up, the wheel easing. Idle, it draws nothing.
// The chat is its own text, so a mouse selection takes chat text only;
// popups are drawn over it.

import { type MouseEvent, type Selection, TextRenderable } from "@opentui/core"
import { onResize, useRenderer } from "@opentui/solid"
import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import type { Color, Line } from "../view/text"
import { screen } from "./screen"
import { color, styledText, type ThemeName } from "./theme"

/** The frame clock's period while something moves. */
const FRAME_MS = 16

/** Lines as one text node; redrawn only when they change. */
function Lines(props: {
  lines: Line[]
  theme: ThemeName
  bg?: Color
  width?: number
  selectable?: boolean
  onMouseUp?: (event: MouseEvent) => void
  onMouseDrag?: (event: MouseEvent) => void
  onMouseDown?: (event: MouseEvent) => void
}) {
  let node: TextRenderable | undefined
  let last = ""
  createEffect(() => {
    const key = JSON.stringify(props.lines)
    if (!node || key === last) return
    last = key
    // Solid's `content` prop takes strings only; styled text goes in directly.
    node.content = styledText(props.lines, props.theme, props.bg ?? "bg")
  })
  return (
    <text
      ref={node}
      fg={color("fg", props.theme)}
      bg={color(props.bg ?? "bg", props.theme)}
      selectionBg={color("selection", props.theme)}
      height={props.lines.length}
      flexShrink={0}
      wrapMode="none"
      selectable={props.selectable ?? false}
      onMouseUp={props.onMouseUp}
      onMouseDrag={props.onMouseDrag}
      onMouseDown={props.onMouseDown}
      {...(props.width !== undefined ? { width: props.width } : {})}
    />
  )
}

export function Window(props: { app: App; theme: ThemeName }) {
  const renderer = useRenderer()
  const app = props.app
  const [rev, setRev] = createSignal(0)
  const bump = () => setRev((n) => n + 1)
  let burstTimer: ReturnType<typeof setTimeout> | undefined
  let toastTimer: ReturnType<typeof setTimeout> | undefined
  let frameTimer: ReturnType<typeof setTimeout> | undefined
  let lastKey = ""

  // The frame clock: runs while something moves, redraws when the frame would differ.
  const tick = () => {
    frameTimer = undefined
    const { key, moving } = app.animate()
    if (key !== lastKey) {
      lastKey = key
      bump()
    }
    if (moving) frameTimer = setTimeout(tick, FRAME_MS)
  }
  const wake = () => {
    if (frameTimer === undefined) frameTimer = setTimeout(tick, FRAME_MS)
  }

  const changed = () => {
    const due = app.burst.deadline()
    if (due !== undefined) {
      clearTimeout(burstTimer)
      burstTimer = setTimeout(() => app.tick(), Math.max(0, due - app.now()))
    }
    if (app.toast) {
      clearTimeout(toastTimer)
      toastTimer = setTimeout(bump, Math.max(0, app.toast.until - app.now()) + 10)
    }
    bump()
    wake()
  }
  app.onChange(changed)
  const copy = (selection: Selection) => {
    const text = selection.getSelectedText()
    if (!text) return
    let copied = false
    try {
      copied = renderer.copyToClipboardOSC52(text)
    } catch {
      // No terminal to copy with (tests): say how to copy instead.
    }
    app.showToast(copied ? "Copied to the clipboard" : "Shift+drag to copy with the terminal")
  }
  renderer.on("selection", copy)
  onCleanup(() => {
    clearTimeout(frameTimer)
    clearTimeout(burstTimer)
    clearTimeout(toastTimer)
    renderer.off("selection", copy)
  })
  // A selection is of what is on screen: a new layout ends it.
  onResize(() => {
    renderer.clearSelection()
    app.scroll.release()
    bump()
  })
  renderer.setBackgroundColor(color("bg", props.theme))
  renderer.setCursorColor(color("accent", props.theme))
  const current = createMemo(() => {
    rev()
    return screen(app, renderer.width, renderer.height)
  })
  createEffect(() => {
    const cursor = current().cursor
    if (cursor) renderer.setCursorPosition(cursor[0] + 1, cursor[1] + 1, true)
    else renderer.setCursorPosition(0, 0, false)
  })
  // A click on a tool or a thought, without dragging a selection, folds or unfolds it.
  const click = (event: MouseEvent) => {
    if (event.button !== 0 || renderer.getSelection()?.getSelectedText()) return
    const owner = current().owners[event.y - current().chatTop]
    if (owner !== undefined) app.toggle(owner)
  }
  const bg = () => color("bg", props.theme)
  return (
    <box
      flexDirection="column"
      width="100%"
      height="100%"
      backgroundColor={bg()}
      onMouseScroll={(event: MouseEvent) => {
        const direction = event.scroll?.direction
        if (direction === "up" || direction === "down") app.wheel(direction)
      }}
    >
      <Lines lines={[current().bar]} theme={props.theme} bg="panel" />
      <box height={current().chatTop - 1} flexShrink={0} backgroundColor={bg()} />
      <box flexDirection="row" height={current().chat.length} flexShrink={0} backgroundColor={bg()}>
        <box width={current().left} flexShrink={0} backgroundColor={bg()} />
        <Lines
          lines={current().chat}
          theme={props.theme}
          width={current().width}
          selectable
          onMouseUp={click}
          // While text is selected the chat stays put, so the selection stays on its text.
          onMouseDown={() => app.scroll.release()}
          onMouseDrag={() => app.scroll.hold()}
        />
        <box flexGrow={1} backgroundColor={bg()} />
      </box>
      <Lines lines={current().bottom} theme={props.theme} />
      <Show when={current().overlay !== undefined}>
        <box
          position="absolute"
          left={current().overlay?.x ?? 0}
          top={current().overlay?.y ?? 0}
          width={current().width}
          height={current().overlay?.lines.length ?? 0}
          zIndex={10}
        >
          <Lines lines={current().overlay?.lines ?? []} theme={props.theme} bg="panel" width={current().width} />
        </box>
      </Show>
    </box>
  )
}
