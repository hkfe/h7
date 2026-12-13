// What opens above the input: the `/` menu, an approval, a question, or a
// picker. The screen draws it in a box with the title in its top border
// and the keys in its bottom border.

import type { Line } from "../view/text"

export interface Popup {
  title: string
  lines: Line[]
  /** The keys, in plain words. */
  hint: string
  /** [column, row] of the cursor in `lines`, when it shows there. */
  cursor?: [number, number]
}
