// Golden scenes' shared steps: a prompt whose turn stops at an approval.
import { key } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import type { Stage } from "../scene"

/** Sends `text` and answers the approval it brings: Enter (Yes) or Esc (No). */
export async function answer(s: Stage, text: string, with_: "enter" | "escape") {
  s.type(text)
  s.press(key("enter"))
  await s.until(() => s.app.cards.length > 0, "the approval")
  // A card takes no answer for its first moment.
  s.advance(GUARD_MS)
  s.press(key(with_))
  await s.until(() => s.app.cards.length === 0 && s.app.session?.busy === false, "the turn's end")
  // The title comes from a call of its own, after the turn.
  await s.until(() => s.app.title() === "Fake answer", "the chat's title")
}
