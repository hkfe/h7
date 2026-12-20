// snap/golden.ts: the world a golden scene plays in is its scenario's.
import { describe, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { GOLDEN, checkScenario, checkSize, coverage, goldenWorld, scenarioIds, sceneIds, toml } from "../snap/golden"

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

  test("a scenario that would reach outside its world is refused before anything is written", () => {
    const refused: [Parameters<typeof checkScenario>[0], string][] = [
      [{ fake_claude: "/home/me/.claude/x.jsonl" }, "relative path"],
      [{ fake_claude: "C:\\x.jsonl" }, "relative path"],
      [{ fake_claude: "C:x.jsonl" }, "relative path"],
      [{ fake_claude: "..\\x.jsonl" }, "relative path"],
      [{ fake_claude: "\\\\srv\\share\\x.jsonl" }, "relative path"],
      [{ fake_claude: "a/../../x.jsonl" }, "relative path"],
      [{ chats: { "../x": "chat.jsonl" } }, "plain id"],
      [{ chats: { c1: "../../secret.jsonl" } }, "relative path"],
      [{ scripts: { "../config.toml": "" } }, "plain file name"],
      [{ scripts: { "a/b/c.luau": "" } }, "plain file name"],
      [{ scripts: { "a\\b.luau": "" } }, "plain file name"],
      [{ scripts: { "hi.luau": "", "HI.luau": "" } }, "only in case"],
      [{ repos: { "../x": { branch: "main" } } }, "plain name"],
      [{ repos: { "C:": { branch: "main" } } }, "plain name"],
      [{ repos: { alpha: { branch: "main" }, Alpha: { branch: "main" } } }, "only in case"],
      [{ repos: { x: { branch: "../main" } } }, "branch name"],
      [{ repos: { x: { branch: "a\\b" } } }, "branch name"],
      [{ repos: { x: { branch: "main", fake_claude: "../../y.jsonl" } } }, "relative path"],
      [{ config: { claude: "/bin/claude" } }, "may not set"],
      [{ config: { plugins: { allowed: { runner: ["run:claude"] } } } }, "mention claude"],
    ]
    for (const [scenario, why] of refused) expect(() => goldenWorld(scenario, "/nowhere")).toThrow(why)
    expect(() => goldenWorld({}, "/nowhere", "..")).toThrow("plain name")
    expect(() => goldenWorld({}, "/nowhere", "C:\\x")).toThrow("plain name")
    expect(() => checkScenario({ scripts: { "hi/plugin.toml": "" }, repos: { beta: { branch: "fix/login" } } }, "beta")).not.toThrow()
  })

  test("a ui.key's window size is the scene's", () => {
    const scenario = { step: [{ send: { type: "ui.key", key: "idle", columns: 60, rows: 20 } }] }
    expect(() => checkSize(scenario, [60, 20])).not.toThrow()
    expect(() => checkSize(scenario, [40, 12])).toThrow("60x20")
  })
})

describe("golden coverage", () => {
  test("a scenario with no scene and a scene with no scenario are both found", () => {
    expect(coverage(["a/x", "a/y"], ["a/x", "b/z"])).toEqual([
      "scenarios/a/y.toml: no golden scene plays it (snap/golden/a/y.scene.ts)",
      "snap/golden/b/z.scene.ts: no scenario qa/golden/scenarios/b/z.toml",
    ])
  })

  test("every golden scenario has its scene, and every scene its scenario", () => {
    expect(scenarioIds().length).toBeGreaterThan(0)
    expect(coverage(scenarioIds(), sceneIds())).toEqual([])
  })

  test("every golden scenario's world can be made", () => {
    for (const id of scenarioIds()) {
      const scenario = Bun.TOML.parse(readFileSync(join(GOLDEN, "scenarios", `${id}.toml`), "utf8"))
      expect(() => checkScenario(scenario)).not.toThrow()
    }
  })

  test("the tool-kinds frame shows each tool of the batch on a row of its own", () => {
    const frame = readFileSync(join(GOLDEN, "v1", "transcript", "tool-kinds.snap"), "utf8")
    const rows = frame.split("\n").filter((row) => row.startsWith("|"))
    const samples = [
      "● Read src/main.rs",
      "● Edit src/main.rs",
      "● Write notes.md",
      "● Edit a.ipynb",
      "● Run cargo test -p h7-core",
      "● Search 'fn main' in src",
      "● Search **/*.rs",
      "● Fetch https://example.com/docs",
      "● Search 'h7 agent cli' on the web",
      "● Todos 0/2 done",
      "● Skill example-skill",
      "● example-server:lookup",
    ]
    for (const sample of samples) expect(rows.find((row) => row.includes(sample))).toBeDefined()
  })
})
