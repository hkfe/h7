// The question in a small window: its text scrolls and its buttons stay.
import type { Scene } from "../scene"
import { ACCOUNTS, askFirst, LONG_NAME, onAccount, openPicker, WORK } from "../world"

export default {
  name: "accounts-question-narrow",
  size: [38, 18],
  async play(s) {
    await onAccount(s, ACCOUNTS)
    await openPicker(s)
    s.press({ name: "down" })
    // What the account is known to have left, and no other one's name.
    s.limits.set(WORK, { kind: "limits", session: 1, limited: true })
    await askFirst(s, ["claude"])
    await s.snap("first")
    s.press({ name: "right" })
    s.press({ name: "pagedown" })
    await s.snap("stay")
    s.press({ name: "escape" })
    s.limits.clear()
    s.book.move = () => ({ moved: true, needsOk: [] })
    await openPicker(s)
    s.press({ name: "down" })
    s.press({ name: "down" })
    s.press({ name: "down" })
    await askFirst(s, ["claude", WORK, `This project's .claude/settings.json sets apiKeyHelper. Requests may be paid by that key, not by ${LONG_NAME}.`])
  },
} satisfies Scene
