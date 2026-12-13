import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { gitBranch } from "../src/state/git"
import { pickTheme } from "../src/ui/theme"

const temp = () => mkdtempSync(join(tmpdir(), "h7-theme-"))

test("the theme: H7_THEME, then config.toml, then what the terminal says, then dark", () => {
  const home = temp()
  expect(pickTheme({ home })).toBe("dark")
  expect(pickTheme({ home, detected: "light" })).toBe("light")
  writeFileSync(join(home, "config.toml"), `claude = 'x'\ntheme = "dark"\n`)
  expect(pickTheme({ home, detected: "light" })).toBe("dark")
  writeFileSync(join(home, "config.toml"), `theme = 'light'\n`)
  expect(pickTheme({ home, detected: "dark" })).toBe("light")
  expect(pickTheme({ home, env: "dark" })).toBe("dark")
  expect(pickTheme({ home: temp(), env: "purple", detected: null })).toBe("dark")
})

test("the git branch comes from .git/HEAD, in a worktree too, and a detached head shows its commit", () => {
  const repo = temp()
  mkdirSync(join(repo, ".git"))
  writeFileSync(join(repo, ".git", "HEAD"), "ref: refs/heads/feature/x\n")
  mkdirSync(join(repo, "src", "deep"), { recursive: true })
  expect(gitBranch(join(repo, "src", "deep"))).toBe("feature/x")
  writeFileSync(join(repo, ".git", "HEAD"), "0123456789abcdef0123456789abcdef01234567\n")
  expect(gitBranch(repo)).toBe("0123456")

  const worktree = temp()
  const gitDir = join(repo, ".git", "worktrees", "wt")
  mkdirSync(gitDir, { recursive: true })
  writeFileSync(join(gitDir, "HEAD"), "ref: refs/heads/wt-branch\n")
  writeFileSync(join(worktree, ".git"), `gitdir: ${gitDir}\n`)
  expect(gitBranch(worktree)).toBe("wt-branch")
})
