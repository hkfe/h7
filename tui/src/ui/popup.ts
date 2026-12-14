// What takes the input's place while it is open: an approval, a question,
// or a picker. Each is a rounded box `columns` wide, with a dim hint line
// under it.

import type { Line } from "../view/text"

export interface Popup {
  /** The box's rows. */
  lines: Line[]
  /** The keys, in plain words, for the hint line. */
  hint: string
  /** [column, row] of the cursor in `lines`, when it shows there. */
  cursor?: [number, number]
}
