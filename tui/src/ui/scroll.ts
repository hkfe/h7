// The chat area's scroll position. It follows new output until the user
// scrolls up (or selects text); then it stays put and says new messages
// came below. A chat shorter than the window sits at its bottom: the
// first row shown is then negative, blank rows above the chat. The mouse
// wheel eases: a notch moves part of the way at once and the rest over
// the next frames.

export class Scroll {
  /** The first row shown, while not following. */
  private top: number | undefined
  /** Rows the chat had when last shown, and how many fit. */
  private total = 0
  private height = 1
  /** Rows were added below while the user looked further up. */
  newBelow = false
  /** Rows the wheel asked for that have not been scrolled yet. */
  private pending = 0
  /** `hold` stopped the following, not the user. */
  private held = false

  get following(): boolean {
    return this.top === undefined
  }

  /** Rows are hidden below the view. */
  get below(): boolean {
    return this.top !== undefined && this.top < this.total - this.height
  }

  /** The first row to show of `total` in `height` rows (negative: blank rows first); remembers both. */
  window(total: number, height: number): number {
    height = Math.max(1, height)
    if (this.top !== undefined && total > this.total) this.newBelow = true
    this.total = total
    this.height = height
    const bottom = total - height
    if (this.top === undefined) return bottom
    // Held: scrolling back down (`by`) follows again, new rows do not.
    this.top = Math.max(Math.min(0, bottom), Math.min(this.top, bottom))
    return this.top
  }

  /** Scrolls by `rows` (negative is up). */
  by(rows: number) {
    const bottom = this.total - this.height
    this.held = false
    const from = this.top ?? bottom
    const to = Math.max(Math.min(0, bottom), Math.min(bottom, from + rows))
    if (to >= bottom) this.toBottom()
    else this.top = to
  }

  /** The wheel: scrolls by `rows`, half at once and the rest over the next steps. */
  ease(rows: number) {
    if (Math.sign(rows) !== Math.sign(this.pending)) this.pending = 0
    this.pending += rows
    this.step()
  }

  /** One frame of easing; true while some is left. */
  step(): boolean {
    if (this.pending === 0) return false
    const move = Math.sign(this.pending) * Math.max(1, Math.ceil(Math.abs(this.pending) / 2))
    const before = this.top
    this.pending -= move
    this.by(move)
    // At the top or the bottom: nothing more to ease.
    if (this.top === before) this.pending = 0
    return this.pending !== 0
  }

  get easing(): boolean {
    return this.pending !== 0
  }

  /** Stops following where the view is now, while text is selected. */
  hold() {
    if (this.top !== undefined) return
    this.top = this.total - this.height
    this.held = true
  }

  /** The selection is gone: follows again if `hold` stopped it and the user did not scroll since. */
  release() {
    if (this.held) this.toBottom()
  }

  /** Scrolls by a page, keeping two rows of context. */
  page(direction: -1 | 1) {
    this.by(direction * Math.max(1, this.height - 2))
  }

  toBottom() {
    this.top = undefined
    this.held = false
    this.newBelow = false
    if (this.pending > 0) this.pending = 0
  }
}
