// One tool call: a compact row (a dot in the colour of what it does, the
// verb, what it works on, and what came of it) that opens to show its
// input and output. A small edit shows its diff without opening; a
// running command shows its last lines of output under the row. Long
// output folds after OUTPUT_FOLD lines, with a button for the rest.

import { createMemo, createSignal, createUniqueId, For, Show } from "solid-js"

import type { Item } from "./timeline"
import { type DiffLine, hunks, outputLines, toolDiff, toolInputText, toolOutcome, toolVerb } from "./tools"

type Tool = Extract<Item, { kind: "tool" }>

/** Diffs up to this many changed lines show under an edit without opening it. */
export const INLINE_DIFF = 8
/** Output past this many lines folds. */
export const OUTPUT_FOLD = 12
/** Lines of a running command's output under its row. */
const LIVE_LINES = 3

export function ToolRow(props: { tool: Tool; cwd: string }) {
  const [open, setOpen] = createSignal(false)
  const id = createUniqueId()
  const verb = createMemo(() => toolVerb(props.tool.name, props.tool.input, props.cwd))
  const diff = createMemo(() => toolDiff(props.tool.name, props.tool.input))
  const changed = () => (diff() ?? []).filter((l) => l.op !== "same").length
  const smallDiff = () => props.tool.name !== "Write" && diff() !== undefined && changed() > 0 && changed() <= INLINE_DIFF
  const running = () => !props.tool.result && !props.tool.ended
  const state = () =>
    props.tool.asking ? "asking" : running() ? "running" : props.tool.result?.isError ? "err" : props.tool.result ? "ok" : "ended"
  const outcome = () => {
    switch (state()) {
      case "asking":
        return "Waiting for approval"
      case "running":
        return "Running"
      case "ended":
        return "Stopped"
      default:
        return toolOutcome(props.tool.name, props.tool.input, props.tool.result)
    }
  }
  const live = () => (running() ? outputLines(props.tool.output).slice(-LIVE_LINES) : [])

  return (
    <div class="conv-tool" data-kind={verb().kind} data-state={state()} classList={{ "is-open": open() }}>
      <button type="button" class="conv-tool-head" aria-expanded={open()} aria-controls={id} onClick={() => setOpen(!open())}>
        <span class="conv-dot" data-kind={state() === "err" ? "fail" : verb().kind} aria-hidden="true" />
        <span class="conv-tool-verb">{verb().verb}</span>
        <Show when={verb().target}>
          <span class="conv-tool-target">{verb().target}</span>
        </Show>
        <span class="conv-tool-outcome">{outcome()}</span>
        <span class="conv-chev" aria-hidden="true" />
      </button>
      <Show when={!open() && smallDiff()}>
        <Diff lines={diff()!} />
      </Show>
      <Show when={!open() && live().length > 0}>
        <pre class="conv-tool-live" aria-hidden="true">
          {live().join("\n")}
        </pre>
      </Show>
      <Show when={open()}>
        <div class="conv-tool-body" id={id}>
          <Show
            when={diff()}
            fallback={
              <section>
                <h4 class="conv-tool-label">Input</h4>
                <pre class="conv-code">{toolInputText(props.tool.name, props.tool.input)}</pre>
              </section>
            }
          >
            {(lines) => <Diff lines={lines()} whole={props.tool.name === "Write"} />}
          </Show>
          <Show when={props.tool.result ?? (props.tool.output ? { output: props.tool.output, isError: false } : undefined)}>
            {(result) => (
              <section>
                <h4 class="conv-tool-label">{result().isError ? "Error" : "Output"}</h4>
                <Output text={result().output} error={result().isError} />
              </section>
            )}
          </Show>
        </div>
      </Show>
    </div>
  )
}

/** Output, folded past OUTPUT_FOLD lines. */
export function Output(props: { text: string; error?: boolean }) {
  const [all, setAll] = createSignal(false)
  const lines = createMemo(() => outputLines(props.text))
  const shown = () => (all() ? lines() : lines().slice(0, OUTPUT_FOLD))
  return (
    <Show when={lines().length > 0} fallback={<p class="conv-tool-none">No output</p>}>
      <pre class="conv-code" classList={{ "is-error": props.error }}>
        {shown().join("\n")}
      </pre>
      <Show when={lines().length > OUTPUT_FOLD}>
        <button type="button" class="conv-more" aria-expanded={all()} onClick={() => setAll(!all())}>
          {all() ? "Show less" : `Show all ${lines().length} lines`}
        </button>
      </Show>
    </Show>
  )
}

/** A diff: removed and added lines on tinted rows, unchanged runs folded to a gap. */
export function Diff(props: { lines: DiffLine[]; whole?: boolean }) {
  const [all, setAll] = createSignal(false)
  const rows = createMemo(() => (props.whole ? props.lines : hunks(props.lines)))
  const shown = () => (all() ? rows() : rows().slice(0, 60))
  const sign = (op: string) => (op === "add" ? "+" : op === "del" ? "\u2212" : " ")
  return (
    <div class="conv-diff" role="group" aria-label="Changes">
      <For each={shown()}>
        {(row) =>
          row.op === "gap" ? (
            <div class="conv-diff-gap">{`${(row as { count: number }).count} unchanged line${(row as { count: number }).count === 1 ? "" : "s"}`}</div>
          ) : (
            <div class="conv-diff-line" data-op={row.op}>
              <span class="conv-diff-sign" aria-label={row.op === "add" ? "added" : row.op === "del" ? "removed" : undefined}>
                {sign(row.op)}
              </span>
              <span class="conv-diff-text">{(row as DiffLine).text || " "}</span>
            </div>
          )
        }
      </For>
      <Show when={rows().length > 60}>
        <button type="button" class="conv-more" aria-expanded={all()} onClick={() => setAll(!all())}>
          {all() ? "Show less" : `Show all ${rows().length} lines`}
        </button>
      </Show>
    </div>
  )
}
