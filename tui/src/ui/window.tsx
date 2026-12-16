// The full-screen window: the frame from `screen`, drawn with OpenTUI on
// the terminal's own background. It redraws on every change and on
// resize, and runs a frame clock (about 60 fps) only while something
// moves: the spinner, a streamed answer catching up, the wheel easing.
// Idle, it draws nothing. The top bar, the chat, the box over it and the
// input are each their own text, so a mouse selection takes chat text only.

import { type MouseEvent, type Selection, TextRenderable } from "@opentui/core"
import { onResize, useRenderer } from "@opentui/solid"
import { createEffect, createMemo, createSignal, onCleanup } from "solid-js"

import type { App } from "../state/app"
import type { Line } from "../view/text"
import { screen } from "./screen"
import { DEFAULT_BG, DEFAULT_FG, type Palette, selectionColors, styledText } from "./theme"

/** The frame clock's period while something moves. */
const FRAME_MS = 16

/** Lines as one text node; redrawn only when they change. */
function Lines(props: {
  lines: Line[]
  palette: Palette
  selectable?: boolean
  onMouseUp?: (event: MouseEvent) => void
  onMouseDrag?: (event: MouseEvent) => void
  onMouseDown?: (event: MouseEvent) => void
}) {
  let node: TextRenderable | undefined
  let last = ""
  createEffect(() => {
    const key = JSON.stringify(props.lines) + JSON.stringify(props.palette)
    if (!node || key === last) return
    last = key
    // Solid's `content` prop takes strings only; styled text goes in directly.
    node.content = styledText(props.lines, props.palette)
  })
  const selection = selectionColors()
  return (
    <text
      ref={node}
      fg={DEFAULT_FG}
      bg={DEFAULT_BG}
      // The selection has its own text and background.
      selectionBg={selection.bg}
      selectionFg={selection.fg}
      height={props.lines.length}
      flexShrink={0}
      wrapMode="none"
      selectable={props.selectable ?? false}
      onMouseUp={props.onMouseUp}
      onMouseDrag={props.onMouseDrag}
      onMouseDown={props.onMouseDown}
    />
  )
}

export function Window(props: { app: App }) {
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
    const { key, moving, wakeIn } = app.animate()
    if (key !== lastKey) {
      lastKey = key
      bump()
    }
    if (moving) frameTimer = setTimeout(tick, FRAME_MS)
    else if (wakeIn !== undefined) frameTimer = setTimeout(tick, wakeIn)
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
  // The terminal's own background, everywhere.
  renderer.setBackgroundColor(DEFAULT_BG)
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
  return (
    <box
      flexDirection="column"
      width="100%"
      height="100%"
      onMouseScroll={(event: MouseEvent) => {
        const direction = event.scroll?.direction
        if (direction === "up" || direction === "down") app.wheel(direction)
      }}
    >
      <Lines lines={current().top} palette={app.palette} />
      <Lines
        lines={current().chat}
        palette={app.palette}
        selectable
        onMouseUp={click}
        // While text is selected the chat stays put, so the selection stays on its text.
        onMouseDown={() => app.scroll.release()}
        onMouseDrag={() => app.scroll.hold()}
      />
      <Lines lines={current().overlay} palette={app.palette} />
      <Lines lines={current().bottom} palette={app.palette} />
    </box>
  )
}
