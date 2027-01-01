// A problem as the TUI draws it (error codes spec 10.1). @h7/client's
// present() decides the tone, the words, the details and the actions; the
// TUI only draws them: the words as a notice, the fix and cause behind a
// details toggle, and each action as a key hint. In transcript mode (esc,
// then up to the notice) the key runs it: a view opens through the
// window's IntentSurface, retry sends the same request again, and report
// says to run h7 bug.

import { type Problem, type ProblemAction, present, Tone, ViewKind } from "@h7/client"

import type { Level, ProblemHint, ShownProblem } from "../model"

/** The key and words of each action; a view by its kind. */
const RETRY = { key: "r", label: "try again" }
const REPORT = { key: "h", label: "report it: h7 bug" }
const OPEN: Partial<Record<ViewKind, { key: string; label: string }>> = {
  [ViewKind.SETTINGS]: { key: "s", label: "settings" },
  [ViewKind.PLUGINS]: { key: "p", label: "permissions" },
  [ViewKind.LOG]: { key: "l", label: "plugin log" },
  [ViewKind.PICKER]: { key: "b", label: "backends" },
}

function hintOf(action: ProblemAction): ProblemHint | undefined {
  switch (action.kind) {
    case "retry":
      return { ...RETRY, action }
    case "report":
      return { ...REPORT, action }
    case "open": {
      const words = OPEN[action.view.kind]
      return words === undefined ? undefined : { ...words, action }
    }
  }
}

function levelOf(tone: Tone): Level {
  return tone === Tone.ERROR ? "error" : tone === Tone.WARN ? "warn" : "info"
}

/** A problem as a notice: its text (headline and code, then next), its level, and what it keeps for the keys. */
export function shownProblem(p: Problem, opts: { canRetry?: boolean } = {}): { text: string; level: Level; problem: ShownProblem } {
  const shown = present(p)
  const head = p.code ? `${shown.headline} [${p.code}]` : shown.headline
  const hints = shown.actions
    .filter((a) => a.kind !== "retry" || opts.canRetry === true)
    .map(hintOf)
    .filter((h) => h !== undefined)
  return {
    text: shown.next ? `${head}\n${shown.next}` : head,
    level: levelOf(shown.tone),
    problem: { code: p.code, ...(shown.detail ? { detail: shown.detail } : {}), hints },
  }
}
