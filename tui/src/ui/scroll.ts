// The chat area's scroll position. It follows new output until the user
// scrolls up; then it stays put and says new messages came below.

export class Scroll {
  /** The first row shown, while not following. */
  private top: number | undefined
  /** Rows the chat had when last shown, and how many fit. */
  private total = 0
  private height = 1
  /** Rows were added below while the user looked further up. */
  newBelow = false

  get following(): boolean {
    return this.top === undefined
  }

  /** The first row to show of `total` in `height` rows; remembers both. */
  window(total: number, height: number): number {
    height = Math.max(1, height)
    if (this.top !== undefined && total > this.total) this.newBelow = true
    this.total = total
    this.height = height
    const bottom = Math.max(0, total - height)
    if (this.top === undefined) return bottom
    this.top = Math.min(this.top, bottom)
    if (this.top >= bottom) {
      // Scrolled back down: follow again.
      this.toBottom()
      return bottom
    }
    return this.top
  }

  /** Scrolls by `rows` (negative is up). */
  by(rows: number) {
    const bottom = Math.max(0, this.total - this.height)
    const from = this.top ?? bottom
    const to = Math.max(0, Math.min(bottom, from + rows))
    if (to >= bottom) this.toBottom()
    else this.top = to
  }

  /** Scrolls by a page, keeping two rows of context. */
  page(direction: -1 | 1) {
    this.by(direction * Math.max(1, this.height - 2))
  }

  toBottom() {
    this.top = undefined
    this.newBelow = false
  }
}
