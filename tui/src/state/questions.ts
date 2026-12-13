// An AskUserQuestion call being answered, one question at a time.

import type { Event } from "../protocol"

export type Question = Extract<Event, { kind: "question" }>["questions"][number]

export class Questions {
  /** The question shown. */
  index = 0
  /** The highlighted option. */
  cursor = 0
  /** Ticked options of a multi-select question. */
  ticked = new Set<number>()
  answers: Record<string, string> = {}

  constructor(
    readonly requestId: string,
    readonly questions: Question[],
  ) {}

  current(): Question | undefined {
    return this.questions[this.index]
  }

  moveBy(step: number) {
    const count = this.current()?.options.length ?? 0
    if (count > 0) this.cursor = Math.min(count - 1, Math.max(0, this.cursor + step))
  }

  /** Space: ticks or unticks the highlighted option of a multi-select. */
  toggle() {
    if (!this.current()?.multi_select) return
    if (!this.ticked.delete(this.cursor)) this.ticked.add(this.cursor)
  }

  /** Enter: records the answer and moves on. True when all are answered. */
  choose(): boolean {
    const question = this.current()
    if (!question) return true
    const picked =
      question.multi_select && this.ticked.size > 0 ? [...this.ticked].sort((a, b) => a - b) : [this.cursor]
    this.answers[question.question] = picked
      .map((i) => question.options[i]?.label)
      .filter((l) => l !== undefined)
      .join(", ")
    this.index++
    this.cursor = 0
    this.ticked.clear()
    return this.index >= this.questions.length
  }
}
