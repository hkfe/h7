// The transcript on the screen, for what is outside it: the window's keys
// scroll it, the context menu copies from it. Only one shows at a time.

export type Scroll = "line-up" | "line-down" | "page-up" | "page-down" | "start" | "end"

export interface Reach {
  scroll(how: Scroll): void
  focus(): void
  /** Everything, also what is not drawn. */
  selectAll(): void
  /** What the selection copies as; empty with none in it. */
  selected(): string
  /** All of the chat is selected, and in it is a character that was written out as an escape. */
  unseen(): boolean
}

let shown: Reach | undefined

/** The transcript shown now; none on the home screen. */
export const transcriptReach = (): Reach | undefined => shown

/** `reach` is the one shown, until the function returned is called. One drawn anew may come before the old one goes. */
export function showReach(reach: Reach): () => void {
  shown = reach
  return () => {
    if (shown === reach) shown = undefined
  }
}
