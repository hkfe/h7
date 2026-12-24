// snap/golden.ts: the world a golden scene plays in is its scenario's.
import { describe, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { forgetDev } from "../snap/clean_env"
import { GIT_CONFIG, GIT_EXCLUDE, GOLDEN, checkScenario, checkSize, coverage, goldenWorld, inside, needsTestkit, orphans, scenarioIds, scenarioInputs, sceneIds, sceneInputs, toml } from "../snap/golden"
import { answers, asked } from "../snap/golden/approve"
import { LABEL, STAGE_ENV, TESTKIT_ENV, TUNING_ENV, inherited } from "../snap/stage"

describe("golden world", () => {
  test("a scenario's config is TOML, tables after values", () => {
    expect(toml({ plugins: { approvals: { deny: ["Write"] }, status: { done_seconds: 3600 } }, motion: { reduced: true } })).toBe(
      '\n[plugins.approvals]\ndeny = ["Write"]\n\n[plugins.status]\ndone_seconds = 3600\n\n[motion]\nreduced = true\n',
    )
  })

  test("a key that is not bare is quoted, in a table header too", () => {
    const text = toml({ plugins: { "my.plugin": { "a key": 1, plain_key: 2 } } })
    expect(text).toBe('\n[plugins."my.plugin"]\n"a key" = 1\nplain_key = 2\n')
    expect(Bun.TOML.parse(text)).toEqual({ plugins: { "my.plugin": { "a key": 1, plain_key: 2 } } })
  })

  test("the scenario's env reaches the server; what the stage sets is refused", () => {
    const make = goldenWorld({ env: { H7_TEST_CLOCK: "1766100000000" } }, "/nowhere")
    const temp = mkdtempSync(join(tmpdir(), "h7-golden-test-"))
    try {
      expect(make(temp, "/bin/fake-claude").env).toEqual({ H7_TEST_CLOCK: "1766100000000" })
    } finally {
      rmSync(temp, { recursive: true, force: true })
    }
    expect(() => checkScenario({ env: { h7_home: "/x" } })).toThrow("the stage sets it")
    expect(needsTestkit({ H7_TEST_CLOCK: "1" })).toBe("H7_TEST_CLOCK")
    expect(needsTestkit({ H7_PLUGIN_BUDGET_MS: "1" })).toBeUndefined()
    // Another case would not reach the server on Linux and macOS.
    expect(() => checkScenario({ env: { h7_test_clock: "1" } })).toThrow("the server reads H7_TEST_CLOCK")
    expect(() => checkScenario({ env: { H7_TEST_CLOCK: "1" } })).not.toThrow()
    // A tuning variable too: Windows would apply it, Linux and macOS not.
    expect(() => checkScenario({ env: { h7_plugin_budget_ms: "1" } })).toThrow("the server reads H7_PLUGIN_BUDGET_MS")
    expect(() => checkScenario({ env: { H7_PLUGIN_BUDGET_MS: "1" } })).not.toThrow()
  })

  test("the snapshot runners draw no dev badge from the shell they run in", () => {
    const env: Record<string, string | undefined> = { PATH: "/bin", H7_DEV: "1", H7_DEV_LABEL: "main@abc" }
    forgetDev(env)
    expect(env).toEqual({ PATH: "/bin" })
    // Imported first, it runs before chrome.ts reads H7_DEV: a dev shell draws no badge.
    const probe = 'import "./snap/clean_env"; import { tabTitle } from "./src/ui/chrome"; console.log(tabTitle({ title: () => "" }))'
    const run = Bun.spawnSync([process.execPath, "-e", probe], { cwd: join(import.meta.dir, ".."), env: { ...process.env, H7_DEV: "1" }, windowsHide: true })
    expect(run.stdout.toString().trim()).toBe("h7")
    for (const runner of ["run.ts", "golden.ts"]) {
      const source = readFileSync(join(import.meta.dir, "..", "snap", runner), "utf8")
      expect([runner, source.match(/^import .*$/m)?.[0]]).toEqual([runner, 'import "./clean_env"'])
    }
  })

  test("the server gets no testkit or stage variable from the stage's own environment", () => {
    const env = inherited({ PATH: "/bin", H7_TEST_CLOCK: "1", h7_chaos: "x", H7_HOME: "/home/me/.h7", tz: "Europe/Paris", H7_IDLE_TIMEOUT_MS: "100", H7_PLUGIN_BUDGET_MS: "1" })
    expect(env).toEqual({ PATH: "/bin" })
    expect([...TESTKIT_ENV].sort()).toEqual(["H7_CHAOS", "H7_TEST_CLOCK", "H7_TEST_SEED"])
  })

  test("a frame's label is never a window's number", () => {
    expect(LABEL.test("pending")).toBe(true)
    expect(LABEL.test("step-2")).toBe(true)
    expect(LABEL.test("2")).toBe(false)
    expect(LABEL.test("12")).toBe(false)
  })

  test("the stage keeps the same variables to itself as h7-qa", () => {
    const spawn = readFileSync(join(GOLDEN, "..", "..", "devtools", "h7-qa", "src", "spawn.rs"), "utf8")
    const listed = (name: string) => {
      const list = spawn.match(new RegExp(`const ${name}: &\\[&str\\] = &\\[([^\\]]*)\\]`))?.[1] ?? ""
      return [...list.matchAll(/"([A-Z0-9_]+)"/g)].map((m) => m[1]!).sort()
    }
    const own = listed("OWN_ENV")
    expect(own.length).toBeGreaterThan(0)
    expect([...STAGE_ENV].sort()).toEqual(own)
    expect([...TUNING_ENV].sort()).toEqual(listed("TUNING_ENV"))
    expect([...TESTKIT_ENV].sort()).toEqual(listed("TESTKIT_ENV"))
    for (const key of ["H7_TRACE_DIR", "H7_LOCK_DIR", "H7_DISCORD_IPC"]) expect(() => checkScenario({ env: { [key]: "x" } })).toThrow("the stage sets it")
  })

  test("--out is v1 or in it however it is spelled, before v1 is there too", () => {
    const temp = mkdtempSync(join(tmpdir(), "h7-golden-test-"))
    try {
      const v1 = join(temp, "v1")
      for (let i = 0; i < 2; i++) {
        expect(inside(join(temp, "v1", "..", "v1"), v1)).toBe(true)
        expect(inside(join(temp, "V1"), v1)).toBe(true)
        expect(inside(join(temp, "kept"), v1)).toBe(false)
        expect(inside(join(temp, "v1-kept"), v1)).toBe(false)
        // The check walks all of v1 for snaps with no scene.
        expect(inside(join(temp, "v1", "kept"), v1)).toBe(true)
        expect(inside(join(temp, "V1", "kept"), v1)).toBe(true)
        // Nor in the scenarios, whose fixtures it would write over.
        const scenarios = join(temp, "scenarios")
        expect(inside(join(temp, "Scenarios", "transcript"), scenarios)).toBe(true)
        expect(inside(scenarios, scenarios)).toBe(true)
        expect(inside(join(temp, "scenarios-kept"), scenarios)).toBe(false)
        expect(inside(temp, scenarios)).toBe(false)
        mkdirSync(v1, { recursive: true })
        mkdirSync(scenarios, { recursive: true })
      }
    } finally {
      rmSync(temp, { recursive: true, force: true })
    }
  })

  test("what H7 answered fake-claude is read from its log", () => {
    const log = [
      '{"type":"user","message":{}}',
      '{"type":"control_response","response":{"subtype":"success","request_id":"r1"}}',
      '{"type":"control_response","response":{"subtype":"success","request_id":"r2","response":{"behavior":"deny","message":"no"}}}',
      "",
    ].join("\n")
    expect(answers(log)).toEqual([{ behavior: "deny", requestId: "r2" }])
  })

  test("the requests fake-claude sends are read from its fixture", () => {
    const fixture = readFileSync(join(GOLDEN, "scenarios", "approvals", "write-refused.jsonl"), "utf8")
    expect(asked(fixture)).toEqual(["ab290d7b-95b7-4d0c-8b12-cdc18fa956f8"])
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
      expect(readFileSync(join(work, "beta", ".git", "config"), "utf8")).toBe(GIT_CONFIG)
      // The same text as h7-qa's make_repo writes.
      expect(readFileSync(join(GOLDEN, "..", "..", "devtools", "h7-qa", "src", "spawn.rs"), "utf8")).toContain(JSON.stringify(GIT_CONFIG))
      expect(existsSync(join(work, "beta", "fake-claude.jsonl"))).toBe(true)
      expect(readFileSync(join(work, "beta", ".git", "info", "exclude"), "utf8")).toBe(GIT_EXCLUDE)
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
      [{ scripts: { "Widget/init.luau": "", "widget/plugin.toml": "" } }, "only in case"],
      // A file and a folder of one name (in any case).
      [{ scripts: { "Widget.luau": "", "widget.luau/init.luau": "" } }, 'file "Widget.luau"'],
      [{ scripts: { "w.luau": "", "w.luau/init.luau": "" } }, "only in case, or not at all"],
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
    expect(() => checkScenario({ scripts: { "w/init.luau": "", "w/plugin.toml": "" } })).not.toThrow()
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

  test("a scene that failed has no orphan baselines; one nobody draws does", () => {
    const snaps = ["chats/fork.snap", "chats/fork.2.snap", "chats/fork.pending.snap", "chats/forked.snap", "chats/old.snap", "chats/reopened.snap"]
    // chats/fork threw before it drew a frame; chats/reopened drew its one.
    expect(orphans(snaps, new Set(["chats/reopened.snap"]), ["chats/fork"])).toEqual(["chats/forked.snap", "chats/old.snap"])
  })

  test("every golden scenario has its scene, and every scene its scenario", () => {
    expect(scenarioIds().length).toBeGreaterThan(0)
    expect(coverage(scenarioIds(), sceneIds())).toEqual([])
  })

  test("each scene opens its windows and types what its scenario sends, in its order", () => {
    for (const id of sceneIds()) {
      const scenario = Bun.TOML.parse(readFileSync(join(GOLDEN, "scenarios", `${id}.toml`), "utf8"))
      const source = readFileSync(join(import.meta.dir, "..", "snap", "golden", `${id}.scene.ts`), "utf8")
      expect([id, ...sceneInputs(source)]).toEqual([id, ...scenarioInputs(scenario)])
    }
  })

  test("a scene's inputs are read window by window", () => {
    const source =
      'cwd: "alpha",\nchat: "c1",\nconst beta = await s.window(join(dirname(s.world.cwd), "beta"))\nawait s.send("ping")\nawait beta.send("read it")\ns.type("/fork a")\nawait answer(s, "write it", "escape")'
    const want = ['window 1 in "alpha" chat c1', 'window 2 in "beta" chat new', "1: ping", "2: read it", "1: /fork a", "1: write it", "1: approve deny"]
    expect(sceneInputs(source)).toEqual(want)
    const scenario = {
      clients: ["a", "b"],
      step: [
        { client: "a", send: { type: "session.open", cwd: "$WORK/alpha", chat_id: "c1" } },
        { client: "b", send: { type: "session.open", cwd: "${WORK}/beta" } },
        { client: "a", send: { type: "session.send", text: "ping" } },
        { client: "b", send: { type: "session.send", text: "read it" } },
        { client: "a", send: { type: "command.run", name: "fork", args: "a" } },
        { client: "a", send: { type: "session.open" } },
        { client: "a", send: { type: "session.send", text: "write it" } },
        { client: "a", send: { type: "session.approve", decision: "deny" } },
      ],
    }
    expect(scenarioInputs(scenario)).toEqual(want)
  })

  test("a scene that answers otherwise, or opens elsewhere, than its scenario differs from it", () => {
    const scenario = { step: [{ send: { type: "session.open", cwd: "$WORK" } }, { send: { type: "session.send", text: "write it" } }, { send: { type: "session.approve", decision: "deny" } }] }
    expect(sceneInputs('await answer(s, "write it", "escape")')).toEqual(scenarioInputs(scenario))
    expect(sceneInputs('await answer(s, "write it", "enter")')).not.toEqual(scenarioInputs(scenario))
    expect(sceneInputs('cwd: "alpha",\nawait answer(s, "write it", "escape")')).not.toEqual(scenarioInputs(scenario))
    expect(sceneInputs('chat: "c1",\nawait answer(s, "write it", "escape")')).not.toEqual(scenarioInputs(scenario))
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
      // MultiEdit: one row, its two edits under it.
      "● Edit src/lib.rs",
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
