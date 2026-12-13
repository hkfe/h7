// The live viewport (OpenTUI's split footer) and the scrollback above it.

import { type CliRenderer, RGBA, TextRenderable } from "@opentui/core"
import { onResize, useRenderer } from "@opentui/solid"
import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js"

import type { App } from "../state/app"
import { type Line, wrapHanging } from "../view/text"
import { styledText, type ThemeName } from "./theme"
import { view, viewLines } from "./view"
import { SHIMMER_STEP_MS } from "./working"

/** Writes finished lines into the terminal's scrollback, above the viewport. */
export function writeHistory(renderer: CliRenderer, history: Line[], theme: ThemeName) {
  if (history.length === 0) return
  renderer.writeToScrollback((ctx) => {
    const lines = history.flatMap((line) => wrapHanging(line, ctx.width))
    const root = new TextRenderable(ctx.renderContext, {
      content: styledText(lines, theme),
      fg: RGBA.defaultForeground(),
      width: ctx.width,
      height: lines.length,
      wrapMode: "none",
    })
    return { root, width: ctx.width, height: lines.length, startOnNewLine: true, trailingNewline: true }
  })
}

/** One part of the viewport: its lines as one styled text. */
function Part(props: { lines: Line[]; theme: ThemeName }) {
  let node: TextRenderable | undefined
  createEffect(() => {
    // Solid's `content` prop takes strings only; styled text goes in directly.
    if (node) node.content = styledText(props.lines, props.theme)
  })
  return (
    <Show when={props.lines.length > 0}>
      <text ref={node} fg={RGBA.defaultForeground()} height={props.lines.length} wrapMode="none" />
    </Show>
  )
}

export function Viewport(props: { app: App; theme: ThemeName }) {
  const renderer = useRenderer()
  const app = props.app
  const [rev, setRev] = createSignal(0)
  const bump = () => setRev((n) => n + 1)
  let burstTimer: ReturnType<typeof setTimeout> | undefined
  const changed = () => {
    writeHistory(renderer, app.takeHistory(), props.theme)
    const due = app.burst.deadline()
    if (due !== undefined) {
      clearTimeout(burstTimer)
      burstTimer = setTimeout(() => app.tick(), Math.max(0, due - app.now()))
    }
    bump()
  }
  app.onChange(changed)
  changed()
  // The working line's shimmer moves while a turn runs.
  let step: number | undefined
  const animation = setInterval(() => {
    const elapsed = app.workingFor()
    const next = elapsed === undefined ? undefined : Math.floor(elapsed / SHIMMER_STEP_MS)
    if (next !== step) {
      step = next
      bump()
    }
  }, SHIMMER_STEP_MS / 2)
  onCleanup(() => {
    clearInterval(animation)
    clearTimeout(burstTimer)
  })
  onResize(bump)
  renderer.setCursorColor(RGBA.defaultForeground())
  const current = createMemo(() => {
    rev()
    return view(app, renderer.terminalWidth, renderer.terminalHeight)
  })
  createEffect(() => {
    const v = current()
    const height = Math.max(1, viewLines(v).length)
    if (renderer.screenMode === "split-footer" && renderer.footerHeight !== height) renderer.footerHeight = height
    if (v.cursor) renderer.setCursorPosition(v.cursor[0] + 1, v.cursor[1] + 1, true)
    else renderer.setCursorPosition(0, 0, false)
  })
  return (
    <box flexDirection="column" width="100%">
      <Part lines={current().live} theme={props.theme} />
      <Part lines={current().panels} theme={props.theme} />
      <Part lines={current().bottom} theme={props.theme} />
    </box>
  )
}
