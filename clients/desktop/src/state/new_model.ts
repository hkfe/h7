// The model a new thread runs on while the user chose none. The server
// cannot say it before the thread starts, as the agent picks it then: this
// is what the last new one got, kept for the home screen's button.

const KEPT = "h7.model.new"

export interface NewModel {
  model: string
  /** The agent that picked it; empty for Claude Code. */
  backend: string
}

/** The one kept last; none before the first new thread, or when nothing can be kept. */
export function keptModel(): NewModel | undefined {
  try {
    const kept: unknown = JSON.parse(globalThis.localStorage?.getItem(KEPT) ?? "null")
    const { model, backend } = (kept ?? {}) as Partial<Record<keyof NewModel, unknown>>
    return typeof model === "string" && model !== "" && typeof backend === "string" ? { model, backend } : undefined
  } catch {
    return undefined
  }
}

export function keepModel(kept: NewModel) {
  try {
    globalThis.localStorage?.setItem(KEPT, JSON.stringify(kept))
  } catch {
    // Without it the button says only what it is for.
  }
}
