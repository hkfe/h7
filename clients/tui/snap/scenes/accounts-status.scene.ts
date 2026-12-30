// The status line names the account the thread is on, once its provider has more than one.
import type { Scene } from "../scene"
import { ACCOUNTS, LONG, onAccount, WORK } from "../world"

export default {
  name: "accounts-status",
  size: [100, 16],
  async play(s) {
    await onAccount(s, ACCOUNTS.slice(0, 1))
    await s.snap("one")
    s.book.list = ACCOUNTS.slice(0, 2)
    s.book.changed()
    await s.until(() => s.app.account()?.name === "Main", "the main account")
    await s.snap("two")
    s.book.list = ACCOUNTS
    s.book.changed()
    for (const [login, label] of [
      [WORK, "work"],
      [LONG, "long"],
    ] as const) {
      s.limits.set(login, { kind: "limits", session: 0.07, weekly: 0.61, limited: false })
      s.say({ kind: "swapped", from: "claude", backend: login })
      await s.until(() => s.app.login() === login && s.app.usageLimits?.session === 0.07, label)
      await s.snap(label)
    }
    s.limits.set(WORK, { kind: "limits", limited: false, paid_extra: true })
    s.say({ kind: "swapped", from: LONG, backend: WORK })
    s.book.list = ACCOUNTS.map((a) => (a.id === WORK ? { ...a, removed: true } : a))
    s.book.changed()
    await s.until(() => s.app.account()?.removed === true && s.app.usageLimits?.paidExtra === true, "a removed account")
  },
} satisfies Scene
