// The account picker in a narrow window: the highlighted row is written out under the list.
import { ServerError } from "../../src/connection/port"
import type { Scene } from "../scene"
import { ACCOUNTS, onAccount, openPicker } from "../world"

export default {
  name: "accounts-picker-narrow",
  size: [38, 22],
  async play(s) {
    await onAccount(s, ACCOUNTS)
    await openPicker(s)
    await s.snap("open")
    s.press({ name: "down" })
    s.press({ name: "down" })
    s.press({ name: "down" })
    await s.snap("long-name")
    s.book.move = () => new Promise(() => {})
    s.press({ name: "enter" })
    await s.snap("asking")
    s.press({ name: "escape" })
    await openPicker(s)
    s.type("5")
    s.book.move = () => Promise.reject(new ServerError("internal", "Uni is signed out. Nothing was sent. (on the computer H7 runs on: h7 account login claude Uni)"))
    s.press({ name: "enter" })
    await s.until(() => s.app.picker?.kind === "accounts" && s.app.picker.accounts.refusal !== undefined, "the refusal")
  },
} satisfies Scene
