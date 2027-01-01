import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { buildCommit, buildVersion, workspaceVersion } from "../scripts/version"
import { versionLine } from "../src/version"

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

test("a nightly's version wins over the Cargo.toml one", () => {
  const toml = '[workspace.package]\nversion = "0.6.0-dev"\n'
  expect(buildVersion({}, toml)).toBe("0.6.0-dev")
  expect(buildVersion({ H7_BUILD_VERSION: "" }, toml)).toBe("0.6.0-dev")
  expect(buildVersion({ H7_BUILD_VERSION: "0.6.0-nightly.202612190341" }, toml)).toBe("0.6.0-nightly.202612190341")
})

test("the commit comes from H7_BUILD_COMMIT, then git, then GITHUB_SHA", () => {
  const sha = "1a2b3c4d5e6f7a8b9c0d1a2b3c4d5e6f7a8b9c0d"
  expect(buildCommit({ H7_BUILD_COMMIT: "abc1234", GITHUB_SHA: sha }, () => "fff0000")).toBe("abc1234")
  expect(buildCommit({ GITHUB_SHA: sha }, () => "fff0000\n")).toBe("fff0000")
  expect(buildCommit({ GITHUB_SHA: sha }, () => undefined)).toBe("1a2b3c4")
  expect(buildCommit({}, () => "fatal: not a git repository")).toBe("")
  expect(buildCommit({}, () => undefined)).toBe("")
})

test("h7 --version is two words, the commit as build metadata", () => {
  expect(versionLine("0.6.0-dev", "abc1234")).toBe("h7 0.6.0-dev+abc1234")
  expect(versionLine("0.6.0", "")).toBe("h7 0.6.0")
  // packaging/h7up/core.py: `<what> <version>`, X.Y.Z then [-+] and the rest.
  expect(versionLine("0.6.0-nightly.202612190341", "abc1234").split(" ")).toEqual(["h7", "0.6.0-nightly.202612190341+abc1234"])
})
