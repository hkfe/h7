import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { compareVersions, workspaceVersion } from "../scripts/version"

test("the version comes from [workspace.package] in Cargo.toml", () => {
  const toml = '[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "1.2.3"\nedition = "2024"\n\n[dependencies.x]\nversion = "9"\n'
  expect(workspaceVersion(toml)).toBe("1.2.3")
  expect(workspaceVersion(toml.replaceAll("\n", "\r\n"))).toBe("1.2.3")
  expect(() => workspaceVersion('[package]\nversion = "1.0.0"\n')).toThrow()
})

test("the repository's Cargo.toml has a version the build can use", () => {
  const toml = readFileSync(join(import.meta.dir, "..", "..", "..", "Cargo.toml"), "utf8")
  expect(workspaceVersion(toml)).toMatch(/^\d+\.\d+\.\d+/)
})

test("versions are compared by number", () => {
  expect(["2.35", "2.4", "2.3.4", "13.10", "13.3"].sort(compareVersions)).toEqual(["2.3.4", "2.4", "2.35", "13.3", "13.10"])
  expect(compareVersions("13.3.0", "13.3")).toBe(0)
  expect(compareVersions("13.3.1", "13.3")).toBeGreaterThan(0)
})
