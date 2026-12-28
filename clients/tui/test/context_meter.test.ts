// The status line's context meter (0.5's status plugin arithmetic): how
// full the context is, and how many of its cells are on.

import { expect, test } from "bun:test"

import { contextPercent, meterOn } from "../src/ui/chrome"

test("the context is a share of a known window, and the meter shows any use and all of a full one", () => {
  const cases: [number | undefined, number | undefined, number | undefined, number | undefined][] = [
    // used, window -> percent, cells on (of 6)
    [46_000, 200_000, 23, 1],
    [0, 200_000, 0, 0],
    [1, 200_000, 0, 0],
    [2_000, 200_000, 1, 1],
    [100_000, 200_000, 50, 3],
    [300_000, 200_000, 100, 6],
    [12_000, 0, undefined, undefined],
    [12_000, undefined, undefined, undefined],
  ]
  for (const [used, window, pct, on] of cases) {
    const got = contextPercent(used, window)
    expect([used, window, got, got === undefined ? undefined : meterOn(got)]).toEqual([used, window, pct, on])
  }
})
