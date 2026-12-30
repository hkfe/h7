// Sixty accounts: the picker scrolls past the nine that have a number, and what is typed filters them.
import { account } from "../../test/sdk_fakes"
import type { Scene } from "../scene"
import { ACCOUNTS, onAccount, openPicker } from "../world"

export default {
  name: "accounts-picker-many",
  size: [80, 24],
  async play(s) {
    const more = Array.from({ length: 53 }, (_, i) => account(`claude.more${String(i).padStart(4, "0")}`, i % 5 === 0 ? `Customer ${i} with a rather long name` : `Customer ${i}`))
    await onAccount(s, [...ACCOUNTS, ...more])
    await openPicker(s)
    s.press({ name: "pagedown" })
    s.press({ name: "pagedown" })
    s.press({ name: "pagedown" })
    await s.snap("middle")
    s.press({ name: "end" })
    await s.snap("end")
    s.type("customer 4")
    await s.snap("filter")
    s.type("x")
  },
} satisfies Scene
