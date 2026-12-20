// snap/golden.ts: the world a golden scene plays in is its scenario's.
import { describe, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { goldenWorld, toml } from "../snap/golden"

describe("golden world", () => {
  test("a scenario's config is TOML, tables after values", () => {
    expect(toml({ plugins: { approvals: { deny: ["Write"] }, status: { done_seconds: 3600 } }, motion: { reduced: true } })).toBe(
      '\n[plugins.approvals]\ndeny = ["Write"]\n\n[plugins.status]\ndone_seconds = 3600\n\n[motion]\nreduced = true\n',
    )
  })

  test("its fixture, chats, scripts and repositories are there", () => {
    const temp = mkdtempSync(join(tmpdir(), "h7-golden-test-"))
    try {
      const dir = join(temp, "scenario")
      mkdirSync(dir)
      writeFileSync(join(dir, "mine.jsonl"), "{}\n")
      writeFileSync(join(dir, "chat.jsonl"), '{"cwd":"$WORK"}\n')
      const make = goldenWorld(
        {
          fake_claude: "mine.jsonl",
          chats: { c1: "chat.jsonl" },
          scripts: { "seed.luau": "math.randomseed(7)\n" },
          repos: { beta: { branch: "fix/login" } },
          config: { plugins: { approvals: { deny: ["Write"] } } },
        },
        dir,
        "beta",
      )
      const world = make(join(temp, "w"), "/bin/fake-claude")
      expect(world.cwd).toBe(join(temp, "w", "home", "work", "beta"))
      const work = join(temp, "w", "home", "work")
      expect(readFileSync(join(work, "fake-claude.jsonl"), "utf8")).toBe("{}\n")
      expect(readFileSync(join(work, "beta", ".git", "HEAD"), "utf8")).toBe("ref: refs/heads/fix/login\n")
      expect(existsSync(join(work, "beta", "fake-claude.jsonl"))).toBe(true)
      expect(readFileSync(join(world.home, "scripts", "seed.luau"), "utf8")).toContain("randomseed")
      const config = readFileSync(join(world.home, "config.toml"), "utf8")
      expect(config).toContain('claude = "/bin/fake-claude"')
      expect(config).toContain("[plugins.approvals]")
      expect(config).toContain("[motion]\nreduced = true")
      const chat = join(world.claudeDir, "projects", work.replace(/[^A-Za-z0-9]/g, "-"), "c1.jsonl")
      expect(JSON.parse(readFileSync(chat, "utf8")).cwd).toBe(work)
    } finally {
      rmSync(temp, { recursive: true, force: true })
    }
  })
})
