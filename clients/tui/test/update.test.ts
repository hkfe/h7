import { expect, test } from "bun:test"

import { NO_PYTHON_UPDATE, updaterPath } from "../src/update"

test("the updater is found in the repo during development, or by H7_UP", () => {
  expect(updaterPath({}, "/nowhere/h7")).toMatch(/packaging[\\/]h7up$/)
  expect(updaterPath({ H7_UP: "/nowhere" }, "/nowhere/h7")).toMatch(/packaging[\\/]h7up$/)
  expect(NO_PYTHON_UPDATE).toContain("python.org")
})
