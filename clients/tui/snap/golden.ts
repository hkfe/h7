// The TUI's render of the golden captures (qa/golden, spec §22.2): each
// scene in snap/golden/<area>/<name>.scene.ts plays the scenario
// qa/golden/scenarios/<area>/<name>.toml through the real TUI, in a world
// made from that scenario (its fixture, config, stored chats, scripts and
// repositories), and its frame is qa/golden/v1/<area>/<name>.snap. A
// scene's other windows are <name>.2.snap and on.
//
//   bun snap/golden.ts [--scene <glob>] [--update] [--repeat N] [--out DIR]
//
// H7_SERVER names a built h7-server with fake-claude next to it. Without
// --update it compares each frame with the one in qa/golden/v1 and fails
// on a difference, or (with no --scene) on a `.snap` there with no scene
// or a scenario with no scene. --repeat N plays each scene N times and
// fails if the frames differ. --out DIR keeps the frames the check drew
// there, as qa/golden/v1 would have them (a play that differed from the
// first as <name>.play<N>.snap). A frame a scene takes on the way
// (Stage.snap) is <name>.<label>.snap. The server gets the scenario's
// [env] too; one that sets a testkit variable (H7_TEST_CLOCK) needs a
// testkit build of H7_SERVER, as h7-qa does.
// Exit 0: same (or written); 1: a difference or a failed scene; 2: setup error.

import "./clean_env"

import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs"
import { basename, dirname, join, relative, resolve } from "node:path"

import { canonicalHome } from "../src/connection/address"
import type { Scene } from "./scene"
import { type Frame, NAME, STAGE_ENV, TESTKIT_ENV, TUNING_ENV, playWindows } from "./stage"
import type { World } from "./world"

const ROOT = join(import.meta.dir, "..", "..", "..")
export const GOLDEN = join(ROOT, "qa", "golden")
const SCENES = join(import.meta.dir, "golden")

/** What of an h7-qa scenario makes a golden scene's world. */
export interface Scenario {
  fake_claude?: string
  chats?: Record<string, string>
  config?: Record<string, unknown>
  scripts?: Record<string, string>
  repos?: Record<string, { branch: string; fake_claude?: string }>
  env?: Record<string, string>
  clients?: string[]
  step?: { client?: string; send?: Record<string, unknown> }[]
}

/** A single file name, as h7-qa's `plain_name`: ASCII letters, digits, `.`, `_` and `-`, not starting with `.`. */
const plainName = (name: string) => /^[A-Za-z0-9._-]{1,128}$/.test(name) && !name.startsWith(".")

/** A relative path that stays below where it starts on every system, as h7-qa's `relative`. */
const relativePath = (path: string) => path !== "" && !/[\\:]/.test(path) && path.split("/").every((p) => p !== "" && p !== "." && p !== "..")

/** Whether a config value says `claude` anywhere, in a key or a string. */
function mentionsClaude(value: unknown): boolean {
  if (typeof value === "string") return value.toLowerCase().includes("claude")
  if (Array.isArray(value)) return value.some(mentionsClaude)
  if (value && typeof value === "object") return Object.entries(value).some(([k, v]) => mentionsClaude(k) || mentionsClaude(v))
  return false
}

/**
 * Checks what of `scenario` becomes paths, as h7-qa's `Scenario::check`
 * does, before anything is written: an error says what is wrong.
 */
export function checkScenario(scenario: Scenario, cwd = ""): void {
  const config = scenario.config ?? {}
  for (const key of ["claude", "discord"]) if (key in config) throw new Error(`config may not set \`${key}\`: QA runs fake-claude, with no Discord`)
  if (mentionsClaude(config)) throw new Error("config may not mention claude: QA runs fake-claude only")
  for (const [what, names] of [
    ["scripts", Object.keys(scenario.scripts ?? {})],
    ["repos", Object.keys(scenario.repos ?? {})],
    ["chats", Object.keys(scenario.chats ?? {})],
  ] as const) {
    const folded = new Set<string>()
    for (const name of names) {
      // One file on Windows and macOS.
      if (folded.has(name.toLowerCase())) throw new Error(`${what}: ${JSON.stringify(name)} differs from another only in case`)
      folded.add(name.toLowerCase())
    }
  }
  // A plugin folder too: `Widget/init.luau` and `widget/plugin.toml` are two folders on Linux, one elsewhere;
  // `Widget.luau` and `widget.luau/init.luau` a file and a folder of one name.
  const tops = new Map<string, string>()
  for (const name of Object.keys(scenario.scripts ?? {})) {
    const slash = name.indexOf("/")
    const top = slash < 0 ? `file ${JSON.stringify(name)}` : `folder ${JSON.stringify(name.slice(0, slash))}`
    const key = (slash < 0 ? name : name.slice(0, slash)).toLowerCase()
    const other = tops.get(key)
    if (other !== undefined && other !== top) throw new Error(`scripts: ${top} and ${other} differ only in case, or not at all`)
    tops.set(key, top)
  }
  for (const name of Object.keys(scenario.scripts ?? {})) {
    const parts = name.split("/")
    if (parts.length > 2 || !parts.every(plainName)) throw new Error(`scripts: ${JSON.stringify(name)} is not a plain file name, or one in a plugin folder`)
  }
  for (const [name, repo] of Object.entries(scenario.repos ?? {})) {
    if (!plainName(name)) throw new Error(`repos: ${JSON.stringify(name)} is not a plain name`)
    if (typeof repo.branch !== "string" || !relativePath(repo.branch)) throw new Error(`repos.${name}: ${JSON.stringify(repo.branch)} is not a branch name`)
    if (repo.fake_claude !== undefined && !relativePath(repo.fake_claude)) throw new Error(`repos.${name}: ${JSON.stringify(repo.fake_claude)} is not a relative path`)
  }
  for (const [id, fixture] of Object.entries(scenario.chats ?? {})) {
    if (!plainName(id)) throw new Error(`chats: ${JSON.stringify(id)} is not a plain id`)
    if (!relativePath(fixture)) throw new Error(`chats.${id}: ${JSON.stringify(fixture)} is not a relative path`)
  }
  if (scenario.fake_claude !== undefined && !relativePath(scenario.fake_claude)) throw new Error(`fake_claude: ${JSON.stringify(scenario.fake_claude)} is not a relative path`)
  for (const [key, value] of Object.entries(scenario.env ?? {})) {
    if (STAGE_ENV.some((own) => own.toLowerCase() === key.toLowerCase())) throw new Error(`env may not set ${key}: the stage sets it`)
    // Windows would apply another case, Linux and macOS would not.
    const own = [...TESTKIT_ENV, ...TUNING_ENV].find((own) => own.toLowerCase() === key.toLowerCase() && own !== key)
    if (own) throw new Error(`env sets ${key}: the server reads ${own}`)
    if (typeof value !== "string") throw new Error(`env.${key} is not a string`)
  }
  if (cwd !== "" && !plainName(cwd)) throw new Error(`the scene's cwd ${JSON.stringify(cwd)} is not a plain name`)
}

/** A `ui.key` the scenario sends with a window size must say the scene's size: the plugins draw for it. */
export function checkSize(scenario: Scenario, size: [number, number]): void {
  for (const step of scenario.step ?? []) {
    const send = step.send
    if (send?.type !== "ui.key" || (send.columns === undefined && send.rows === undefined)) continue
    if (send.columns !== size[0] || send.rows !== size[1]) {
      throw new Error(`the scenario's ui.key is ${send.columns}x${send.rows}, the scene ${size[0]}x${size[1]}`)
    }
  }
}

/** A window as both sides say it: its folder under the work folder, and the stored chat it opens (`new`: none). */
const windowLine = (n: number, cwd: string, chat: string | undefined) => `window ${n} in ${JSON.stringify(cwd)} chat ${chat ?? "new"}`

/**
 * What the user does in a scenario, as its scene does it: `window N in
 * "<folder>" chat <id>` where a client first opens a thread (its window, in
 * that order; the folder under $WORK), `N: text` for each `session.send`
 * and `command.run` (as `/name args`) of window N, and `N: approve
 * <decision>` for each `session.approve`.
 */
export function scenarioInputs(scenario: Scenario): string[] {
  const windows: string[] = []
  const out: string[] = []
  for (const step of scenario.step ?? []) {
    const send = step.send
    if (!send) continue
    const client = step.client ?? scenario.clients?.[0] ?? ""
    if (send.type === "session.open" && !windows.includes(client)) {
      windows.push(client)
      const cwd = String(send.cwd ?? "").replace(/^(\$WORK|\$\{WORK\})\/?/, "")
      out.push(windowLine(windows.length, cwd, send.chat_id as string | undefined))
    }
    const n = windows.indexOf(client) + 1
    if (send.type === "session.send") out.push(`${n}: ${send.text}`)
    if (send.type === "command.run") out.push(`${n}: /${send.name}${send.args ? ` ${send.args}` : ""}`)
    if (send.type === "session.approve") out.push(`${n}: approve ${send.decision}`)
  }
  return out
}

/**
 * The same of a scene, read from its source: its first window (the
 * scene's `cwd` and `chat`), each `const x = await s.window(...)` (the
 * last string in the call is its folder), the text each window types
 * (`send`, `type`, `answer`), and what `answer` presses (Enter allows,
 * Esc denies), in the order they come.
 */
export function sceneInputs(source: string): string[] {
  const windows = ["s"]
  const field = (name: string) => source.match(new RegExp(`^\\s*${name}: "([^"]*)"`, "m"))?.[1]
  const out = [windowLine(1, field("cwd") ?? "", field("chat"))]
  const said = /\bconst (\w+) = await s\.window\(([^\n]*)\)|\b(\w+)\.(?:send|type)\("([^"]*)"|\banswer\((\w+), "([^"]*)", "(enter|escape)"/g
  for (const m of source.matchAll(said)) {
    if (m[1]) {
      windows.push(m[1])
      const folder = [...m[2]!.matchAll(/"([^"]*)"/g)].pop()?.[1] ?? ""
      out.push(windowLine(windows.length, folder, undefined))
    } else if (m[3]) out.push(`${windows.indexOf(m[3]) + 1}: ${m[4]}`)
    else {
      const n = windows.indexOf(m[5]!) + 1
      out.push(`${n}: ${m[6]}`, `${n}: approve ${m[7] === "enter" ? "allow" : "deny"}`)
    }
  }
  return out
}

/** A fixture by name, found as h7-qa finds it: next to the scenario, else in qa/fixtures or h7-claude's. */
function fixture(name: string, scenarioDir: string): string {
  for (const dir of [scenarioDir, join(ROOT, "qa", "fixtures"), join(ROOT, "server", "h7-claude", "tests", "fixtures")]) {
    const path = join(dir, name)
    if (existsSync(path)) return path
  }
  throw new Error(`no fixture ${name} for ${scenarioDir}`)
}

/** A TOML value: strings, numbers, booleans and arrays of them. */
function tomlValue(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(tomlValue).join(", ")}]`
  if (typeof value === "string") return JSON.stringify(value)
  if (typeof value === "number" || typeof value === "boolean") return String(value)
  throw new Error(`config: ${JSON.stringify(value)} is not a plain value`)
}

/** A TOML key: bare when it can be, else quoted (a dot or a space would make another table, or no TOML). */
const tomlKey = (key: string) => (/^[A-Za-z0-9_-]+$/.test(key) ? key : JSON.stringify(key))

/** `table` as TOML under `[path]`, its tables after its values. */
export function toml(table: Record<string, unknown>, path: string[] = []): string {
  const plain = (v: unknown) => typeof v !== "object" || v === null || Array.isArray(v)
  const entries = Object.entries(table)
  let out = path.length && entries.some(([, v]) => plain(v)) ? `\n[${path.map(tomlKey).join(".")}]\n` : ""
  for (const [k, v] of entries) if (plain(v)) out += `${tomlKey(k)} = ${tomlValue(v)}\n`
  for (const [k, v] of entries) if (!plain(v)) out += toml(v as Record<string, unknown>, [...path, k])
  return out
}

/** A repository's `.git/config`, as h7-qa's `make_repo` (devtools/h7-qa/src/spawn.rs) writes it. */
export const GIT_CONFIG = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"

/** What fake-claude writes as it runs (its args, its MCP config) is not a
 * change: a repository's ● counts only the recording, the same in every
 * play, however soon git is asked. */
export const GIT_EXCLUDE = "fake-claude.*\n!fake-claude.jsonl\n"

/** Claude's project folder name for `cwd`. */
const projectKey = (cwd: string) => cwd.replace(/[^A-Za-z0-9]/g, "-")

/** The world of `scenario` (in `scenarioDir`); the first window opens in `cwd` under the work folder. */
export function goldenWorld(scenario: Scenario, scenarioDir: string, cwd = "") {
  checkScenario(scenario, cwd)
  return (temp: string, fakeClaude: string): World => {
    const user = join(temp, "home")
    const home = canonicalHome(join(user, ".h7"))
    const claudeDir = join(user, ".claude")
    const work = join(user, "work")
    mkdirSync(home, { recursive: true })
    mkdirSync(work, { recursive: true })
    const config = { ...(scenario.config ?? {}) }
    const motion = { reduced: true, ...((config.motion as Record<string, unknown> | undefined) ?? {}) }
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fakeClaude)}\n${toml({ ...config, motion })}`)
    copyFileSync(fixture(scenario.fake_claude ?? "text.jsonl", scenarioDir), join(work, "fake-claude.jsonl"))
    for (const [name, repo] of Object.entries(scenario.repos ?? {})) {
      const dir = join(work, name)
      mkdirSync(join(dir, ".git", "objects"), { recursive: true })
      mkdirSync(join(dir, ".git", "refs", "heads"), { recursive: true })
      writeFileSync(join(dir, ".git", "HEAD"), `ref: refs/heads/${repo.branch}\n`)
      // As h7-qa's `make_repo` writes it.
      writeFileSync(join(dir, ".git", "config"), GIT_CONFIG)
      mkdirSync(join(dir, ".git", "info"))
      writeFileSync(join(dir, ".git", "info", "exclude"), GIT_EXCLUDE)
      copyFileSync(fixture(repo.fake_claude ?? scenario.fake_claude ?? "text.jsonl", scenarioDir), join(dir, "fake-claude.jsonl"))
    }
    if (Object.keys(scenario.chats ?? {}).length) {
      const dir = join(claudeDir, "projects", projectKey(work))
      mkdirSync(dir, { recursive: true })
      const escaped = JSON.stringify(work).slice(1, -1)
      for (const [id, name] of Object.entries(scenario.chats ?? {})) {
        const text = readFileSync(fixture(name, scenarioDir), "utf8").replaceAll("$WORK", escaped)
        writeFileSync(join(dir, `${id}.jsonl`), text)
      }
    }
    for (const [name, code] of Object.entries(scenario.scripts ?? {})) {
      const path = join(home, "scripts", name)
      mkdirSync(dirname(path), { recursive: true })
      writeFileSync(path, code)
    }
    return { user, home, claudeDir, cwd: join(work, cwd), env: { ...(scenario.env ?? {}) } }
  }
}

/** The `<area>/<name>` of each file under `dir` ending in `suffix`, sorted. */
function ids(dir: string, suffix: string): string[] {
  if (!existsSync(dir)) return []
  const out: string[] = []
  for (const area of readdirSync(dir, { withFileTypes: true }).filter((e) => e.isDirectory())) {
    for (const f of readdirSync(join(dir, area.name))) if (f.endsWith(suffix)) out.push(`${area.name}/${f.slice(0, -suffix.length)}`)
  }
  return out.sort()
}

/** Every golden scenario (qa/golden/scenarios) and scene (snap/golden), by `<area>/<name>`. */
export const scenarioIds = () => ids(join(GOLDEN, "scenarios"), ".toml")
export const sceneIds = () => ids(SCENES, ".scene.ts")

/** What does not match between the scenarios and the scenes: each must have the other. */
export function coverage(scenarios: string[], scenes: string[]): string[] {
  return [
    ...scenarios.filter((id) => !scenes.includes(id)).map((id) => `scenarios/${id}.toml: no golden scene plays it (snap/golden/${id}.scene.ts)`),
    ...scenes.filter((id) => !scenarios.includes(id)).map((id) => `snap/golden/${id}.scene.ts: no scenario qa/golden/scenarios/${id}.toml`),
  ]
}

/** Every golden scene, as `<area>/<name>` and the scene. */
async function loadGolden(): Promise<[string, Scene][]> {
  const out: [string, Scene][] = []
  const areas = readdirSync(SCENES, { withFileTypes: true }).filter((e) => e.isDirectory())
  for (const area of areas.map((e) => e.name).sort()) {
    for (const f of readdirSync(join(SCENES, area)).filter((f) => f.endsWith(".scene.ts")).sort()) {
      const id = `${area}/${f.slice(0, -".scene.ts".length)}`
      const scene = (await import(join(SCENES, area, f))).default as Scene
      if (scene.name !== `golden-${id.replace("/", "-")}` || !NAME.test(scene.name)) throw new Error(`${id}: a golden scene's name must be golden-<area>-<name>`)
      if (scene.world !== "golden") throw new Error(`${id}: a golden scene's world is "golden"`)
      out.push([id, scene])
    }
  }
  return out
}

/**
 * The baselines in `snaps` (as `<area>/<name><suffix>.snap`) no scene drew:
 * not in `written`, and not of a scene in `failed`, whose failure is
 * reported already (its frames, any suffix, were not all drawn).
 */
export function orphans(snaps: string[], written: Set<string>, failed: string[]): string[] {
  const ofFailed = (s: string) => failed.some((id) => s === `${id}.snap` || s.startsWith(`${id}.`))
  return snaps.filter((s) => !written.has(s) && !ofFailed(s))
}

/** A `.snap` file of `id`: `suffix` is a frame's (see `Frame`). */
const snapPath = (id: string, suffix: string) => join(GOLDEN, "v1", `${id}${suffix}.snap`)

/**
 * Whether `a` is `b` or inside it, however they are spelled
 * (`qa/golden/V1` on Windows and macOS), there or not yet: each is resolved
 * from the deepest folder above it that is there, and the two are compared
 * in any case (one that differs from the other only in case is refused on
 * every system), as h7-qa's `inside`.
 */
export function inside(a: string, b: string): boolean {
  const fold = (p: string) => `${resolved(p).replaceAll("\\", "/").toLowerCase().replace(/\/+$/, "")}/`
  return fold(a).startsWith(fold(b))
}

/** `path` made absolute, through the deepest folder above it that is there (its real path), with the rest of it put on by name. */
function resolved(path: string): string {
  const absolute = resolve(path)
  const rest: string[] = []
  let at = absolute
  for (;;) {
    try {
      return join(realpathSync.native(at), ...rest)
    } catch {
      const up = dirname(at)
      if (up === at) return absolute
      rest.unshift(basename(at))
      at = up
    }
  }
}

/** The first variable of `env` only a testkit server reads (by the name it reads: `checkScenario` refuses another case). */
export const needsTestkit = (env: Record<string, string> = {}) => Object.keys(env).find((k) => TESTKIT_ENV.includes(k))

/** Every `.snap` under `dir`, by path under qa/golden/v1. */
function snaps(dir: string): string[] {
  if (!existsSync(dir)) return []
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const path = join(dir, e.name)
    if (e.isDirectory()) return snaps(path)
    return e.name.endsWith(".snap") ? [relative(join(GOLDEN, "v1"), path).replaceAll("\\", "/")] : []
  })
}

/** The first line where `now` differs from `was`. */
function difference(was: string, now: string): string | undefined {
  const [a, b] = [was.split("\n"), now.split("\n")]
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    if (a[i] !== b[i]) return `line ${i + 1}: was ${a[i] ?? "(no line)"}\n      now ${b[i] ?? "(no line)"}`
  }
  return undefined
}

function usage(text: string): never {
  console.error(`golden: ${text}\nusage: bun snap/golden.ts [--scene <glob>] [--update] [--repeat N] [--out DIR]`)
  process.exit(2)
}

if (import.meta.main) {
  const o = { scene: undefined as string | undefined, update: false, repeat: 1, out: undefined as string | undefined }
  const argv = process.argv.slice(2)
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    if (a === "--scene") o.scene = argv[++i] ?? usage("--scene needs a glob")
    else if (a === "--update") o.update = true
    else if (a === "--out") o.out = argv[++i] ?? usage("--out needs a folder")
    else if (a === "--repeat") {
      o.repeat = Number(argv[++i])
      if (!Number.isInteger(o.repeat) || o.repeat < 1 || o.repeat > 10) usage("--repeat takes 1 to 10")
    } else usage(`unknown argument ${a}`)
  }
  if (o.out && o.update) usage("--out goes with a check, not --update")
  if (o.out && inside(o.out, join(GOLDEN, "v1"))) usage("--out is qa/golden/v1 or inside it; the check would write among what it compares")
  if (o.out && inside(o.out, join(GOLDEN, "scenarios"))) usage("--out is in qa/golden/scenarios; the check would write among their fixtures")
  const server = process.env.H7_SERVER
  if (!server) usage("set H7_SERVER to a built h7-server, with fake-claude next to it")
  let testkit: boolean | undefined
  const isTestkit = () => (testkit ??= Bun.spawnSync([server, "--version"], { windowsHide: true }).stdout.toString().includes("+testkit"))
  const all = await loadGolden().catch((e) => usage(String(e)))
  const chosen = o.scene ? all.filter(([id]) => new Bun.Glob(o.scene!).match(id)) : all
  if (!chosen.length) usage(`no golden scene matches ${o.scene}`)
  let bad = 0
  const written = new Set<string>()
  const failed: string[] = []
  for (const [id, scene] of chosen) {
    try {
      const dir = join(GOLDEN, "scenarios", dirname(id))
      const file = join(GOLDEN, "scenarios", `${id}.toml`)
      if (!existsSync(file)) throw new Error(`no scenario ${relative(ROOT, file)}`)
      const scenario = Bun.TOML.parse(readFileSync(file, "utf8")) as Scenario
      checkSize(scenario, scene.size)
      const key = needsTestkit(scenario.env)
      if (key && !isTestkit()) throw new Error(`env sets ${key}, which only a testkit server reads: build it with \`cargo build -p h7-server --features testkit\``)
      const make = goldenWorld(scenario, dir, scene.cwd)
      const plays: Frame[][] = []
      for (let i = 0; i < o.repeat; i++) plays.push(await playWindows(server, scene, make))
      const first = plays[0]!
      const flat = (frames: Frame[]) => frames.map((f) => `${f.suffix}\n${f.text}`).join("\n")
      const other = plays.findIndex((p) => flat(p) !== flat(first))
      // Every baseline is read before anything is kept in --out.
      let why: string | undefined
      for (const frame of first) {
        const path = snapPath(id, frame.suffix)
        written.add(relative(join(GOLDEN, "v1"), path).replaceAll("\\", "/"))
        if (o.update) continue
        const was = existsSync(path) ? readFileSync(path, "utf8").replaceAll("\r\n", "\n") : ""
        const at = difference(was, frame.text)
        if (at && !why) why = `${relative(ROOT, path)} differs at ${at}`
      }
      const keep = (frames: Frame[], name: string, dir: string) => {
        for (const frame of frames) {
          const path = join(dir, relative(join(GOLDEN, "v1"), snapPath(name, frame.suffix)))
          mkdirSync(dirname(path), { recursive: true })
          writeFileSync(path, frame.text)
        }
      }
      if (o.out) {
        keep(first, id, o.out)
        if (other > 0) keep(plays[other]!, `${id}.play${other + 1}`, o.out)
      }
      if (other > 0) throw new Error(`play ${other + 1} of ${o.repeat} drew another frame`)
      if (why) throw new Error(why)
      if (o.update) keep(first, id, join(GOLDEN, "v1"))
      console.log(`${o.update ? "wrote" : "same "} ${id}`)
    } catch (e) {
      bad++
      failed.push(id)
      console.log(`FAIL  ${id}: ${e instanceof Error ? e.message : e}`)
    }
  }
  if (!o.scene && !o.update) {
    for (const orphan of orphans(snaps(join(GOLDEN, "v1")), written, failed)) {
      bad++
      console.log(`FAIL  v1/${orphan}: no golden scene draws it`)
    }
  }
  if (!o.scene) {
    for (const why of coverage(scenarioIds(), all.map(([id]) => id))) {
      bad++
      console.log(`FAIL  ${why}`)
    }
  }
  console.log(`${chosen.length} golden scene(s), ${bad} failed`)
  process.exit(bad ? 1 : 0)
}
