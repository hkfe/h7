// A problem as the window draws it (error codes spec 10.1): @h7/client's
// present() decides the words, the level, the details and what can be done;
// the window draws them as a notice. The rules are the TUI's
// (clients/tui/src/connection/problem.ts), with buttons for its keys.

import { type Problem, type ProblemAction, present, Tone, type View, ViewKind } from "@h7/client"

import type { Level, NoticeStep, ShownProblem } from "../model"
import type { WindowView } from "./intents"

function viewOf(view: View): { label: string; view: WindowView } | undefined {
  switch (view.kind) {
    case ViewKind.SETTINGS:
      return { label: "Settings", view: { kind: "settings" } }
    case ViewKind.PLUGINS:
      return { label: "Plugins", view: { kind: "plugins" } }
    case ViewKind.LOG:
      return { label: "Plugin log", view: { kind: "log", plugin: view.pluginLog ?? "" } }
    case ViewKind.PICKER:
      return { label: "Choose an agent", view: { kind: "picker", option: view.option ?? "" } }
    default:
      return undefined
  }
}

/** A button of a notice. None to try again: a notice does not know what was asked. */
function stepOf(action: ProblemAction): NoticeStep | undefined {
  if (action.kind === "report") return { label: "Report it" }
  return action.kind === "open" ? viewOf(action.view) : undefined
}

const levelOf = (tone: Tone): Level => (tone === Tone.ERROR ? "error" : tone === Tone.WARN ? "warn" : "info")

/** A problem as a notice: its words with the code, and the next step under them. */
export function shownProblem(p: Problem): { text: string; level: Level } & ShownProblem {
  const shown = present(p)
  const head = `${shown.headline} [${p.code}]`
  const steps = shown.actions.map(stepOf).filter((step) => step !== undefined)
  return {
    text: shown.next ? `${head}\n${shown.next}` : head,
    level: levelOf(shown.tone),
    ...(shown.detail ? { detail: shown.detail } : {}),
    ...(steps.length > 0 ? { steps } : {}),
  }
}
