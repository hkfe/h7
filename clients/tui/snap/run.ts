// Plays the snapshot scenes and writes each frame as a `.snap` grid
// (snap/stage.tsx plays one).
//
//   bun snap/run.ts [--scene <glob>] [--out <dir>] [--update] [--repeat N] [--json]
//
// H7_SERVER names a built h7-server with fake-claude next to it.
// --update writes snap/baselines/ (and, with no --scene, removes
// baselines of scenes that are gone). --repeat N plays each scene N
// times, each in a fresh world, and fails if the frames differ.
// Exit 0: written; 1: a scene failed or was not stable; 2: setup error.
//
// Compare and draw the grids with devtools/h7-snap (`h7-snap check`,
// `h7-snap report`).

import "./clean_env"

import { mkdirSync, readdirSync, unlinkSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import { BASELINES, loadScenes, play } from "./stage"

function usage(text: string): never {
  console.error(`snap: ${text}\nusage: bun snap/run.ts [--scene <glob>] [--out <dir>] [--update] [--repeat N] [--json]`)
  process.exit(2)
}

function options(argv: string[]) {
  const o = { scene: undefined as string | undefined, out: undefined as string | undefined, update: false, repeat: 1, json: false }
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i]
    if (a === "--scene") o.scene = argv[++i] ?? usage("--scene needs a glob")
    else if (a === "--out") o.out = argv[++i] ?? usage("--out needs a folder")
    else if (a === "--update") o.update = true
    else if (a === "--json") o.json = true
    else if (a === "--repeat") {
      o.repeat = Number(argv[++i])
      if (!Number.isInteger(o.repeat) || o.repeat < 1 || o.repeat > 10) usage("--repeat takes 1 to 10")
    } else usage(`unknown argument ${a}`)
  }
  return o
}

const o = options(process.argv.slice(2))
const server = process.env.H7_SERVER
if (!server) usage("set H7_SERVER to a built h7-server, with fake-claude next to it")
const all = await loadScenes().catch((e) => usage(String(e)))
const chosen = o.scene ? all.filter((s) => new Bun.Glob(o.scene!).match(s.name)) : all
if (!chosen.length) usage(`no scene matches ${o.scene}`)
const out = o.update ? BASELINES : (o.out ?? join(import.meta.dir, "out"))
mkdirSync(out, { recursive: true })

const results: { name: string; ok: boolean; error?: string }[] = []
for (const scene of chosen) {
  try {
    const plays: string[] = []
    for (let i = 0; i < o.repeat; i++) plays.push(await play(server, scene))
    const differs = plays.findIndex((p) => p !== plays[0])
    if (differs > 0) {
      // Never a baseline: the frames go next to the output for a look.
      const look = o.update ? join(import.meta.dir, "out") : out
      mkdirSync(look, { recursive: true })
      writeFileSync(join(look, `${scene.name}.unstable-1.txt`), plays[0]!)
      writeFileSync(join(look, `${scene.name}.unstable-${differs + 1}.txt`), plays[differs]!)
      throw new Error(`play ${differs + 1} of ${o.repeat} drew another frame`)
    }
    writeFileSync(join(out, `${scene.name}.snap`), plays[0]!)
    results.push({ name: scene.name, ok: true })
    if (!o.json) console.log(`${scene.name}: written`)
  } catch (e) {
    results.push({ name: scene.name, ok: false, error: String(e) })
    if (!o.json) console.error(`${scene.name}: ${e}`)
  }
}
// Baselines of scenes that are gone go only when every scene played.
if (o.update && !o.scene && results.every((r) => r.ok)) {
  const names = new Set(all.map((s) => `${s.name}.snap`))
  for (const f of readdirSync(BASELINES).filter((f) => f.endsWith(".snap") && !names.has(f))) {
    unlinkSync(join(BASELINES, f))
    if (!o.json) console.log(`${f}: removed (no such scene)`)
  }
}
if (o.json) console.log(JSON.stringify({ scenes: results }))
process.exit(results.every((r) => r.ok) ? 0 : 1)
