// The full-screen window: the frame from `screen`, drawn with OpenTUI on
// the terminal's own background. Changes and animations all go through
// one frame clock (`ui/clock`): at most one redraw and one paint a frame,
// at a steady 60 fps (the motion piece's `fps`, lower if the terminal
// cannot keep up) only while something moves: a spinner, a light, a fade,
// a streamed answer catching up, the wheel. Idle, it draws nothing. The top bar, the chat, the box over it and the
// input are each their own text, so a mouse selection takes chat text only.

import { type Clock, type MouseEvent, type Selection, TextRenderable } from "@opentui/core"
import { onResize, useRenderer } from "@opentui/solid"
import { createEffect, createMemo, createSignal, onCleanup } from "solid-js"

import type { App } from "../state/app"
import type { Line } from "../view/text"
import { seesAll } from "../view/tools"
import { type Clipboard, NO_CLIPBOARD } from "../input/clipboard"
import { FrameClock } from "./clock"
import { tabTitle } from "./chrome"
import { screen } from "./screen"
import type { Palette } from "../view/palette"
import { DEFAULT_BG, DEFAULT_FG, selectionColors, styledText } from "./theme"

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

export function Window(props: {
  app: App
  /** Timers for the frame clock (the renderer's clock in tests). */
  timers?: Pick<Clock, "setTimeout" | "clearTimeout">
  /** How long frames take, for the frame clock's rate (tests make them slow). */
  perf?: () => number
  /** Hears the frame clock, for tests. */
  onClock?: (clock: FrameClock) => void
  /** The system clipboard (none in tests). */
  clipboard?: Clipboard
}) {
  const clipboard = props.clipboard ?? NO_CLIPBOARD
  const renderer = useRenderer()
  const app = props.app
  const [rev, setRev] = createSignal(0)
  const bump = () => setRev((n) => n + 1)
  let burstTimer: ReturnType<typeof setTimeout> | undefined
  let toastTimer: ReturnType<typeof setTimeout> | undefined
  const timers = props.timers ?? { setTimeout: (fn: () => void, ms: number) => setTimeout(fn, ms), clearTimeout: (h: unknown) => clearTimeout(h as number) }

  // The frame clock: in a frame that is due, the window is laid out and drawn once, then painted.
  const clock = new FrameClock(
    {
      now: () => app.now(),
      setTimeout: (fn, ms) => timers.setTimeout(fn, ms),
      clearTimeout: (h) => timers.clearTimeout(h as ReturnType<typeof setTimeout>),
      onAnimationTick: (fps, tick) => renderer.onAnimationTick(fps, tick),
    },
    () => {
      app.animate()
      bump()
      return app.animator.next
    },
    () => app.motion.fps,
    props.perf,
  )
  props.onClock?.(clock)
  // Frames the clock did not start (a key, an event) draw what changed, before they paint.
  const frame = async () => clock.frame()
  renderer.setFrameCallback(frame)
  const painted = () => clock.painted()
  const dropped = () => clock.dropped()
  renderer.on("frame", painted)
  renderer.on("frame:dropped", dropped)
  const wake = () => clock.changed()

  const changed = () => {
    const due = app.burst.deadline()
    if (due !== undefined) {
      clearTimeout(burstTimer)
      burstTimer = setTimeout(() => app.tick(), Math.max(0, due - app.now()))
    }
    if (app.toast) {
      clearTimeout(toastTimer)
      toastTimer = setTimeout(wake, Math.max(0, app.toast.until - app.now()) + 10)
    }
    wake()
    // The terminal's tab follows the chat's title.
    const tab = tabTitle(app)
    if (tab !== shownTab) {
      try {
        renderer.setTerminalTitle(tab)
        shownTab = tab
      } catch {
        // Not while the renderer starts or stops; the next change tries again.
      }
    }
  }
  let shownTab: string | undefined
  app.onChange(changed)
  /** Puts text on the clipboard: through the terminal (OSC 52) and the system's own. */
  const copyOut = (text: string) => {
    let copied = false
    try {
      copied = renderer.copyToClipboardOSC52(text)
    } catch {
      // No terminal to copy with (tests).
    }
    return clipboard.writeText(text) || copied
  }
  // Ctrl+C copies what is selected, through the app.
  app.selection = {
    text: () => renderer.getSelection()?.getSelectedText() ?? "",
    clear: () => renderer.clearSelection(),
    copy: copyOut,
  }
  const copy = (selection: Selection) => {
    const text = selection.getSelectedText()
    if (!text) return
    app.showToast(copyOut(text) ? "Copied to the clipboard" : "Shift+drag to copy with the terminal")
  }
  renderer.on("selection", copy)
  onCleanup(() => {
    clock.dispose()
    clearTimeout(burstTimer)
    clearTimeout(toastTimer)
    renderer.removeFrameCallback(frame)
    renderer.off("frame", painted)
    renderer.off("frame:dropped", dropped)
    renderer.off("selection", copy)
  })
  // A selection is of what is on screen: a new layout ends it.
  onResize(() => {
    renderer.clearSelection()
    app.scroll.release()
    wake()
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
  // A click on a tool or a thought, without dragging a selection, folds or
  // unfolds it; on the row under a tool H7 cut, it opens the pager.
  const click = (event: MouseEvent) => {
    if (event.button !== 0 || renderer.getSelection()?.getSelectedText()) return
    const row = event.y - current().chatTop
    // Beside the transcript, in a plugin's split: not a row of it.
    const at = current().chatColumns
    if (at && (event.x < at[0] || event.x >= at[0] + at[1])) return
    const owner = current().owners[row]
    if (owner !== undefined) app.click(owner, seesAll(current().chat[row] ?? []))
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
      onMouseDown={() => app.touched()}
    >
      <Lines lines={current().top} palette={app.palette} />
      <Lines
        lines={current().chat}
        palette={app.palette}
        selectable
        onMouseUp={click}
        // While text is selected the chat stays put, so the selection stays on its text.
        onMouseDown={() => {
          app.touched()
          app.scroll.release()
        }}
        onMouseDrag={() => app.dragged()}
      />
      <Lines lines={current().overlay} palette={app.palette} />
      <Lines lines={current().bottom} palette={app.palette} />
    </box>
  )
}
