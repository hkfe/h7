// @vitest-environment jsdom

// The token in the page's address: taken, kept, forgotten, and taken again
// when a new link is pasted into a tab that is already open.

import { afterEach, beforeEach, expect, it, vi } from "vitest"

import { forgetToken, takeToken, watchToken } from "../../src/core/connection"
import { until } from "../helpers"

let stop: (() => void) | undefined
beforeEach(() => {
  sessionStorage.clear()
  history.replaceState(null, "", "/")
})
afterEach(() => {
  stop?.()
  stop = undefined
})

it("takes the token from the fragment, keeps it and clears the address bar", () => {
  history.replaceState(null, "", "/#token=abc")
  expect(takeToken()).toBe("abc")
  expect(location.hash).toBe("")
  expect(sessionStorage.getItem("h7.token")).toBe("abc")
  // A reload: the address has no token, the kept one is used.
  expect(takeToken()).toBe("abc")
  forgetToken()
  expect(takeToken()).toBeUndefined()
})

it("starts over when a new link is pasted into an open tab", async () => {
  history.replaceState(null, "", "/#token=old")
  const current = takeToken()
  const reload = vi.fn()
  stop = watchToken(current, reload)
  // A fragment-only navigation: the page is not loaded again, only hashchange fires.
  location.hash = "#token=new"
  await until(() => reload.mock.calls.length === 1)
  expect(sessionStorage.getItem("h7.token")).toBe("new")
  expect(location.hash).toBe("")
})

it("does not start over for the same link or another fragment", async () => {
  history.replaceState(null, "", "/#token=same")
  const reload = vi.fn()
  stop = watchToken(takeToken(), reload)
  location.hash = "#token=same"
  location.hash = "#elsewhere"
  await new Promise((resolve) => setTimeout(resolve, 50))
  expect(reload).not.toHaveBeenCalled()
  expect(sessionStorage.getItem("h7.token")).toBe("same")
})

it("starts over when a tab that had no token gets one", async () => {
  const reload = vi.fn()
  stop = watchToken(undefined, reload)
  location.hash = "#token=first"
  await until(() => reload.mock.calls.length === 1)
})
