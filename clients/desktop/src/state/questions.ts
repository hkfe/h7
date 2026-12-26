// An AskUserQuestion call being answered, one question at a time. Each
// question has its options and an `Other` to type into; with several,
// left and right move between them and a last step reviews the answers
// before they go. It is the TUI's (clients/tui/src/state/questions.ts), but
// that a multi-select's answer is always its ticks and the user's own words,
// also after a look back at it, and that a click may leave an open `Other`.

import type { Question } from "../protocol"

/** What a key did: moved on, sent the answers, or cancelled. */
export type Step = "stay" | "submit" | "cancel"

export class Questions {
  /** The question shown; `questions.length` is the review. */
  index = 0
  /** The highlighted option; the one after the options is `Other`. */
  cursor = 0
  /** Ticked options of each multi-select question, kept while moving between them. */
  private ticks = new Map<number, Set<number>>()
  /** By the question's text, which may be any word: `constructor` is no answer yet. */
  answers: Record<string, string> = Object.create(null)
  /** The answer being typed into `Other`, while it is. */
  typing: string | undefined
  /** What was typed into each question's `Other`. */
  private others = new Map<number, string>()
  /** What was being typed into an `Other` left open, which opens with it again. */
  private drafts = new Map<number, string>()

  constructor(
    readonly requestId: string,
    readonly questions: Question[],
    /**
     * Cut to fit: an option or skip, but no `Other` (the server answers
     * Claude with its own question texts).
     */
    readonly cut = false,
  ) {}

  /** The shown question's options, and `Other` unless the questions were cut. */
  choices(): number {
    return (this.current()?.options.length ?? 0) + (this.cut ? 0 : 1)
  }

  /** Ticked options of the shown multi-select question. */
  get ticked(): Set<number> {
    let set = this.ticks.get(this.index)
    if (!set) this.ticks.set(this.index, (set = new Set()))
    return set
  }

  current(): Question | undefined {
    return this.questions[this.index]
  }

  /** True on the last step of several questions: the review. */
  reviewing(): boolean {
    return this.questions.length > 1 && this.index >= this.questions.length
  }

  /** True once question `i` has an answer. */
  answered(i: number): boolean {
    const question = this.questions[i]
    return question !== undefined && this.answers[question.question] !== undefined
  }

  /** What was typed into question `i`'s `Other`. */
  typed(i: number): string | undefined {
    return this.others.get(i)
  }

  /** Options to move between: the options and `Other`, or Submit and Cancel. */
  private count(): number {
    if (this.reviewing()) return 2
    return this.choices()
  }

  moveBy(step: number) {
    this.cursor = Math.min(this.count() - 1, Math.max(0, this.cursor + step))
  }

  /** Space: ticks or unticks the highlighted option of a multi-select. */
  toggle() {
    const question = this.current()
    if (!question?.multi_select || this.cursor >= question.options.length) return
    if (!this.ticked.delete(this.cursor)) this.ticked.add(this.cursor)
  }

  /** Right and left: to the next or the previous step. */
  go(step: number) {
    const last = this.questions.length > 1 ? this.questions.length : this.questions.length - 1
    const index = Math.min(last, Math.max(0, this.index + step))
    if (index === this.index) return
    if (this.typing?.trim()) this.drafts.set(this.index, this.typing)
    // What is left on a multi-select is its answer.
    this.gather()
    this.show(index)
  }

  private show(index: number) {
    this.index = index
    this.typing = this.drafts.get(index)
    this.cursor = this.typing === undefined ? 0 : this.choices() - 1
  }

  /** True if a multi-select has something to go on with: a tick, or the user's own words. */
  hasPicked(): boolean {
    return this.ticked.size > 0 || this.others.has(this.index)
  }

  /** A multi-select's answer: the ticked options, then what was typed; none without either. */
  private gather() {
    const question = this.current()
    if (!question?.multi_select) return
    const own = this.others.get(this.index)
    if (this.hasPicked()) this.answer([...(this.ticked.size > 0 ? [this.tickedLabels(question)] : []), ...(own === undefined ? [] : [own])].join(", "))
    else delete this.answers[question.question]
  }

  private tickedLabels(question: Question): string {
    return [...this.ticked]
      .sort((a, b) => a - b)
      .map((i) => question.options[i]?.label)
      .filter((l) => l !== undefined)
      .join(", ")
  }

  /** Enter. */
  choose(): Step {
    if (this.reviewing()) {
      if (this.cursor !== 0) return "cancel"
      // Every question needs an answer: go to the first one without.
      const missing = this.questions.findIndex((_, i) => !this.answered(i))
      if (missing < 0) return "submit"
      this.show(missing)
      return "stay"
    }
    const question = this.current()
    if (!question) return "submit"
    if (this.cursor === question.options.length && !this.cut) {
      this.typing = this.others.get(this.index) ?? ""
      return "stay"
    }
    if (this.cursor >= question.options.length) return "stay"
    if (question.multi_select) {
      // With nothing picked it is the highlighted option, which shows its tick from then on.
      if (!this.hasPicked()) this.ticked.add(this.cursor)
      this.gather()
    } else this.answer(question.options[this.cursor]?.label ?? "")
    return this.next()
  }

  /** While typing into `Other`: a character, Backspace, Enter, Esc. */
  type(key: "enter" | "escape" | "backspace" | string): Step {
    if (this.typing === undefined) return "stay"
    if (key === "escape") {
      this.typing = undefined
      this.drafts.delete(this.index)
    } else if (key === "backspace") this.typing = [...this.typing].slice(0, -1).join("")
    else if (key === "enter") {
      const text = this.typing.trim()
      this.typing = undefined
      this.drafts.delete(this.index)
      const question = this.current()
      if (!question) return "stay"
      if (!text) {
        // Emptied, what was typed before is no answer any more.
        const was = this.others.get(this.index)
        this.others.delete(this.index)
        if (question.multi_select) this.gather()
        else if (was !== undefined && this.answers[question.question] === was) delete this.answers[question.question]
        return "stay"
      }
      this.others.set(this.index, text)
      if (question.multi_select) this.gather()
      else this.answer(text)
      return this.next()
    } else this.typing += key
    return "stay"
  }

  private answer(text: string) {
    const question = this.current()
    if (question) this.answers[question.question] = text
  }

  /** On to the next question, the review, or done. */
  private next(): Step {
    const single = this.questions.length === 1
    if (single) return "submit"
    // The next question; after the last, the review.
    this.show(this.index + 1)
    return "stay"
  }
}
