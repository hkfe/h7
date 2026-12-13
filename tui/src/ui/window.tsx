// The full-screen window: the frame from `screen`, drawn with OpenTUI and
// redrawn on every change, on resize, and while the working shimmer moves.
// The chat is its own text, so a mouse selection takes chat text only.

import { type MouseEvent, RGBA, type Selection, TextRenderable } from "@opentui/core"
import { onResize, useRenderer } from "@opentui/solid"
import { createEffect, createMemo, createSignal, onCleanup } from "solid-js"

import type { App } from "../state/app"
import type { Line } from "../view/text"
import { chatWidth, screen, SIDE } from "./screen"
import { color, styledText, type ThemeName } from "./theme"
import { SHIMMER_STEP_MS } from "./working"

/** Lines as one text node. */
function Lines(props: {
  lines: Line[]
  theme: ThemeName
  width?: number
  selectable?: boolean
  onMouseUp?: (event: MouseEvent) => void
}) {
  let node: TextRenderable | undefined
  createEffect(() => {
    // Solid's `content` prop takes strings only; styled text goes in directly.
    if (node) node.content = styledText(props.lines, props.theme)
  })
  return (
    <text
      ref={node}
      fg={color("fg", props.theme)}
      bg={color("bg", props.theme)}
      selectionBg={color("selection", props.theme)}
      height={props.lines.length}
      flexShrink={0}
      wrapMode="none"
      selectable={props.selectable ?? false}
      onMouseUp={props.onMouseUp}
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
  }
  app.onChange(changed)
  // The working shimmer moves while a turn runs.
  let step: number | undefined
  const animation = setInterval(() => {
    const elapsed = app.workingFor()
    const next = elapsed === undefined ? undefined : Math.floor(elapsed / SHIMMER_STEP_MS)
    if (next !== step) {
      step = next
      bump()
    }
  }, SHIMMER_STEP_MS / 2)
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
    clearInterval(animation)
    clearTimeout(burstTimer)
    clearTimeout(toastTimer)
    renderer.off("selection", copy)
  })
  onResize(bump)
  renderer.setBackgroundColor(color("bg", props.theme))
  renderer.setCursorColor(color("fg", props.theme))
  const current = createMemo(() => {
    rev()
    return screen(app, renderer.width, renderer.height)
  })
  createEffect(() => {
    const cursor = current().cursor
    if (cursor) renderer.setCursorPosition(cursor[0] + 1, cursor[1] + 1, true)
    else renderer.setCursorPosition(0, 0, false)
  })
  const sides = (text: string) => current().chat.map((): Line => [{ text, style: { fg: "border" } }])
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
      backgroundColor={color("bg", props.theme)}
      onMouseScroll={(event: MouseEvent) => {
        const direction = event.scroll?.direction
        if (direction === "up" || direction === "down") app.wheel(direction)
      }}
    >
      <Lines lines={[current().header]} theme={props.theme} />
      <box flexDirection="row" height={current().chat.length} flexShrink={0}>
        <Lines lines={sides("│  ")} theme={props.theme} width={SIDE} />
        <Lines
          lines={current().chat}
          theme={props.theme}
          width={chatWidth(current().columns)}
          selectable
          onMouseUp={click}
        />
        <Lines lines={sides("  │")} theme={props.theme} width={SIDE} />
      </box>
      <Lines lines={current().lower} theme={props.theme} />
    </box>
  )
}
