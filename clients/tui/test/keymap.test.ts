// The key map in the TUI: its own keys bound to the shared action ids, the
// keys it keeps, chords sent whole, which-key, help from the bindings.

import { afterEach, expect, test } from "bun:test"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { ACTIONS, type ActionId, actionInfo, Capabilities } from "@h7/client"
import { KeyEvent, parseKeypress } from "@opentui/core"

import type { Script } from "../mock/server"
import type { KeyBinding, UiPiece } from "../src/model"
import { GUARD_MS } from "../src/state/app"
import { keyName } from "../src/state/keys"
import { char } from "../src/input/key"
import { fromTerminal } from "../src/input/terminal"
import { LIST_KEYS } from "../src/connection/sdk/agents"
import { actionFor, BINDINGS, boundActions, keyProblems, type KeyMode, linkCaps } from "../src/input/actions"
import { h7Help, h7Shortcuts, keyReserved, keysFor, pluginRows, step, WHICH_KEY_MS, whichKey } from "../src/input/keymap"
import { frameText, screen } from "../src/ui/screen"
import { type World, demo, press, type, waitFor, world } from "./helpers"

let w: World | undefined
afterEach(async () => {
  await w?.close()
  w = undefined
})

const bindings: KeyBinding[] = [
  { key: "ctrl+space t", description: "threads", action: "agents.threads" },
  { key: "ctrl+space g s", description: "status", action: "git.status" },
  { key: "ctrl+space g l", description: "log", action: "git.log" },
  { key: "ctrl+b", description: "threads", action: "agents.threads" },
  { key: "ctrl+c x", description: "never", action: "bad.copy" },
  { key: "idle", description: "screensaver", after_ms: 300000 },
]
const chords: Script = { ...demo, ui: [{ kind: "keys", bindings }] }
const keysSent = (w: World) => w.server.keys.map((k) => (k.type === "ui.key" ? k.key : ""))
const space = char(" ", { ctrl: true })

/** Each action the TUI binds a key to, once. */
const bound = [...new Set(Object.values(BINDINGS).flatMap((b) => [...b.byKey.values()]))]
/** The capabilities those actions need: taken from the registry, never written here. */
const needed = [...new Set(bound.map((id) => actionInfo(id).capability))]
/** A server that lists every capability the TUI's actions need, and one that lists none. */
const listed = Capabilities.from(needed.flatMap((cap) => (cap === null ? [] : [cap])))
const none = Capabilities.from([])

test("every action the TUI binds is gated by a capability", () => {
  expect(needed.length).toBeGreaterThan(0)
  expect(needed).not.toContain(null)
})

test("a key runs the action its mode binds it to; a plain character in a non-empty composer is text", () => {
  const cases: [KeyMode, string, boolean, ActionId | undefined][] = [
    ["composer", "enter", false, "actions.send"],
    ["composer", "ctrl+enter", false, "actions.steer"],
    ["composer", "esc", true, "actions.stop"],
    ["composer", "up", true, "actions.history_prev"],
    ["composer", "/", true, "actions.commands"],
    ["composer", "/", false, undefined],
    ["composer", "?", false, undefined],
    ["composer", "y", true, undefined],
    ["composer", "y", false, undefined],
    ["composer", "ctrl+r", false, "actions.recent_chats"],
    ["card", "y", true, "actions.approve"],
    ["card", "e", true, "actions.approve_edit"],
    ["card", "n", true, "actions.deny"],
    ["card", "esc", true, "actions.deny"],
    ["card", "ctrl+enter", false, "actions.steer"],
    ["card", "enter", true, undefined],
    ["card", "/", true, undefined],
    ["card", "ctrl+o", true, "actions.tool_detail"],
  ]
  for (const [mode, key, empty, want] of cases) expect([mode, key, empty, actionFor(mode, key, { caps: listed, empty })]).toEqual([mode, key, empty, want])
})

test("an action the server did not list is not run and not shown", () => {
  expect(actionFor("composer", "enter", { caps: none, empty: false })).toBeUndefined()
  expect(actionFor("card", "y", { caps: none, empty: true })).toBeUndefined()
  expect(h7Help(none)).toEqual([])
  expect(h7Shortcuts(none)).toEqual([])
})

test("help and shortcuts have one row per bound action the server listed", () => {
  expect(h7Help(listed)).toHaveLength(bound.length)
  expect(h7Shortcuts(listed)).toHaveLength(bound.length)
})

test("a server that lists no schema capability gates nothing; one that does gates on its list", () => {
  // The 0.5 server's hello lists only its own feature names.
  const old = linkCaps(["output.delta", "errors.v2", "ui.keys"])
  expect(boundActions(old).map(([id]) => id).sort()).toEqual([...bound].sort())
  expect(actionFor("composer", "enter", { caps: old, empty: false })).toBe("actions.send")
  // A 0.6 server that lists other capabilities but not the TUI's.
  const other = linkCaps(["catalog.v1"])
  expect(boundActions(other)).toEqual([])
  expect(actionFor("composer", "enter", { caps: other, empty: false })).toBeUndefined()
  expect(boundActions(linkCaps(listed.ids)).map(([id]) => id).sort()).toEqual([...bound].sort())
})

test("the default keys bind only known actions, and no key twice in one mode", () => {
  expect(keyProblems()).toEqual([])
})

test("the key map binds every actions.* id, or the parity ledger says why not", () => {
  const ids = Object.keys(ACTIONS)
  expect(ids.filter((id) => !id.startsWith("actions."))).toEqual([])
  // The threads list and the plan bind through keymap with the plugins' keys (SdkServer), not BINDINGS.
  const bound = new Set<string>([...Object.values(BINDINGS).flatMap((b) => [...b.byKey.values()]), ...Object.keys(LIST_KEYS)])
  const ledger = readFileSync(join(import.meta.dir, "..", "parity.toml"), "utf8")
  expect(ids.filter((id) => !bound.has(id as ActionId) && !ledger.includes(`"action:${id}" = "gap: `))).toEqual([])
})

/** TS, TOML and Markdown files under `dir`, leaving out installs, builds and the `skip` folders. */
function sources(dir: string, skip: string[], out: string[] = []): string[] {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const at = join(dir, e.name)
    if (["node_modules", "target", "dist", ".git"].includes(e.name) || skip.includes(at)) continue
    if (e.isDirectory()) sources(at, skip, out)
    else if (/\.(ts|tsx|toml|md)$/.test(e.name)) out.push(at)
  }
  return out
}

test("no ui.* action id is left outside the desktop client", () => {
  // The registry was ui.*; it is actions.* now. A quoted old id is one a rename missed.
  // The desktop client is its owner's to rename; the archive keeps old plans as they were.
  const names = Object.keys(ACTIONS).map((id) => id.slice("actions.".length))
  const old = new RegExp(`["'\`:]ui\\.(${names.join("|")})["'\`]`)
  const root = join(import.meta.dir, "..", "..", "..")
  const skip = [join(root, "clients", "desktop"), join(root, "docs", "archive")]
  const left = ["clients", "sdk", "docs", "server/services/schema"].flatMap((d) => sources(join(root, d), skip)).filter((f) => old.test(readFileSync(f, "utf8")))
  expect(left).toEqual([])
}, 30_000)

test("a plugin binding that starts with a key the TUI uses never runs; a free key does", () => {
  const own = Object.values(BINDINGS).flatMap((b) => [...b.byKey.keys()])
  const taken: KeyBinding[] = [...own, "ctrl+c", "ctrl+w", "tab"].map((key) => ({ key: `${key} x`, description: "taken", action: "p.taken" }))
  for (const b of taken) expect([b.key, keyReserved(b.key.split(" ")[0]!), step(taken, [], b.key.split(" ")[0]!).kind]).toEqual([b.key, true, "none"])
  expect(step([{ key: "ctrl+b", description: "free", action: "p.free" }], [], "ctrl+b")).toEqual({ kind: "run", key: "ctrl+b" })
})

test("ctrl+space is named so a leader chord can start with it", () => {
  expect(keyName(space)).toBe("ctrl+space")
  expect(keyName(char(" "))).toBe(" ")
})

/** What the TUI names the key a terminal sends as `bytes`. */
function decoded(bytes: string, kitty = false): string {
  const parsed = parseKeypress(bytes, { useKittyKeyboard: kitty })
  if (!parsed) throw new Error(`no key in ${JSON.stringify(bytes)}`)
  return keyName(fromTerminal(new KeyEvent(parsed)))
}

test("a terminal's ctrl+space is the leader, legacy and kitty", () => {
  expect(decoded("\x00")).toBe("ctrl+space")
  expect(decoded("\x1b[32;5u", true)).toBe("ctrl+space")
})

test("F keys reach the key map by name", () => {
  expect(decoded("\x1bOP")).toBe("f1")
  expect(decoded("\x1b[15~")).toBe("f5")
})

test("a key steps through the chords: run, wait or nothing", () => {
  expect(step(bindings, [], "ctrl+b")).toEqual({ kind: "run", key: "ctrl+b" })
  expect(step(bindings, [], "ctrl+space")).toEqual({ kind: "wait", keys: ["ctrl+space"] })
  expect(step(bindings, ["ctrl+space"], "g")).toEqual({ kind: "wait", keys: ["ctrl+space", "g"] })
  expect(step(bindings, ["ctrl+space", "g"], "s")).toEqual({ kind: "run", key: "ctrl+space g s" })
  expect(step(bindings, ["ctrl+space"], "x")).toEqual({ kind: "none" })
  // A chord that starts with a key H7 keeps never starts.
  expect(step(bindings, [], "ctrl+c")).toEqual({ kind: "none" })
  expect(step(bindings, [], "idle")).toEqual({ kind: "none" })
})

test("which-key lists the next keys; a prefix of longer chords counts them", () => {
  expect(whichKey(bindings, ["ctrl+space"])).toEqual([
    ["g", "+2 keys"],
    ["t", "threads"],
  ])
  expect(whichKey(bindings, ["ctrl+space", "g"])).toEqual([
    ["l", "log"],
    ["s", "status"],
  ])
})

test("help rows come from the bindings, one per action", () => {
  expect(pluginRows(bindings)).toEqual([
    ["ctrl+space t, ctrl+b", "threads"],
    ["ctrl+space g s", "status"],
    ["ctrl+space g l", "log"],
  ])
  expect(keysFor(bindings, "agents.threads")).toEqual(["ctrl+space t", "ctrl+b"])
  expect(keysFor(bindings, "bad.copy")).toEqual([])
})

test("a chord goes to the scripts as one key once its last key comes; esc or a stray key ends it", async () => {
  w = await world(chords)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "hi")
  press(w.app, space)
  press(w.app, char("g"))
  press(w.app, char("s"))
  await waitFor(() => keysSent(w!).length === 1, "the chord")
  expect(keysSent(w)).toEqual(["ctrl+space g s"])
  expect(w.app.composer.text()).toBe("hi")
  press(w.app, space)
  press(w.app, "escape")
  press(w.app, space)
  press(w.app, char("x"))
  // The chord is over: t types.
  press(w.app, char("t"))
  await Bun.sleep(50)
  expect(keysSent(w)).toEqual(["ctrl+space g s"])
  expect(w.app.composer.text()).toBe("hit")
})

test("after a stray leader, Enter sends and Ctrl+C and Ctrl+D do their job", async () => {
  w = await world(chords)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "hi")
  press(w.app, space)
  press(w.app, "enter")
  await waitFor(() => w!.server.received.some((m) => m.type === "session.send"), "the send")
  expect(w.app.composer.text()).toBe("")
  // Ctrl+C stops the turn as it does with no chord.
  w.app.session!.busy = true
  press(w.app, space)
  press(w.app, char("c", { ctrl: true }))
  await waitFor(() => w!.server.received.some((m) => m.type === "session.interrupt"), "the interrupt")
  w.app.session!.busy = false
  press(w.app, space)
  press(w.app, char("d", { ctrl: true }))
  expect(w.app.quit).toBe(true)
  expect(keysSent(w)).toEqual([])
})

test("which-key shows the next keys 400 ms after the leader, over the input, and follows the chord", async () => {
  w = await world(chords)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, space)
  expect(w.app.whichKey()).toBeUndefined()
  expect(shown(w).join("\n")).not.toContain("esc cancel")
  w.advance(WHICH_KEY_MS)
  let rows = shown(w)
  let top = rows.findIndex((r) => r.includes("╭─ ctrl+space "))
  expect(top).toBeGreaterThan(0)
  expect(rows[top + 1]).toContain("g     +2 keys             t     threads")
  expect(rows[top + 2]).toContain("esc cancel")
  // Just over the composer.
  expect(rows[top + 3]).toMatch(/^\s*[┌╭]─+[┐╮]\s*$/)
  press(w.app, char("g"))
  expect(shown(w).join("\n")).not.toContain("esc cancel")
  w.advance(WHICH_KEY_MS)
  rows = shown(w)
  top = rows.findIndex((r) => r.includes("╭─ ctrl+space g "))
  expect(rows[top + 1]).toContain("l     log                 s     status")
  press(w.app, char("l"))
  await waitFor(() => keysSent(w!).length === 1, "the chord")
  expect(keysSent(w)).toEqual(["ctrl+space g l"])
  expect(w.app.whichKey()).toBeUndefined()
})

test("the shortcuts list the plugins' keys; a binding is found by its action, not its description", async () => {
  w = await world({ ...demo, ui: [{ kind: "keys", bindings: [{ key: "ctrl+space t", description: "threads", action: "agents.threads" }, { key: "ctrl+b", description: "threads" }] }] })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  // A binding is found by its action, not its description.
  expect(keysFor(w.app.bindings, "agents.threads")).toEqual(["ctrl+space t"])
  press(w.app, char("?"))
  const text = shown(w, 100, 30).join("\n")
  expect(text).toContain("ctrl+space t threads")
})

test("a long key gets its own row in the shortcuts; which-key widens for a long next key", async () => {
  const long: KeyBinding[] = [
    { key: "ctrl+space pagedown", description: "next page", action: "pager.next" },
    { key: "ctrl+b", description: "threads", action: "agents.threads" },
    { key: "ctrl+space t", description: "threads", action: "agents.threads" },
  ]
  w = await world({ ...demo, ui: [{ kind: "keys", bindings: long }] })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, char("?"))
  let rows = shown(w, 100, 30)
  // Two keys of one action: a row of their own.
  expect(rows.some((r) => /│ ctrl\+b, ctrl\+space t threads +│$/.test(r))).toBe(true)
  press(w.app, char("?"))
  press(w.app, space)
  w.advance(WHICH_KEY_MS)
  rows = shown(w, 100, 30)
  const top = rows.findIndex((r) => r.includes("╭─ ctrl+space "))
  expect(rows[top + 1]).toContain(`${"pagedown".padEnd(9)}${"next page".padEnd(20)}${"t".padEnd(9)}threads`)
})

const threads: UiPiece = {
  kind: "list",
  key: "threads",
  title: "threads",
  columns: [{ key: "name", min: 12, flex: true }],
  rows: [{ id: "t:1", cells: { name: [{ text: "fix the crash" }] } }],
}

test("over a script's list a chord waits, then goes to the script whole, so the chord that opened it closes it", async () => {
  w = await world({ ...chords, keys: { "ctrl+space t": [threads], "threads:ctrl+space t": [{ kind: "close", key: "threads" }] } })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, space)
  press(w.app, char("t"))
  await waitFor(() => w!.app.screens.size > 0, "the list")
  // Esc ends the chord only: the list stays.
  press(w.app, space)
  press(w.app, "escape")
  expect(w.app.screens.size).toBe(1)
  press(w.app, space)
  press(w.app, char("t"))
  await waitFor(() => w!.app.screens.size === 0, "the list to close")
  const sent = w.server.keys.filter((k) => k.type === "ui.key")
  expect(sent).toHaveLength(2)
  expect(sent[1]).toMatchObject({ view: "threads", key: "ctrl+space t", row: "t:1" })
})

test("in a subagent's view a chord leaves the view and goes to the scripts; esc mid-chord keeps the view", async () => {
  w = await world(chords)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "split it into agents")
  press(w.app, "enter")
  await waitFor(() => w!.app.cards.length > 0, "agent 2's approval")
  w.advance(GUARD_MS)
  press(w.app, char("1"))
  await waitFor(() => w!.app.transcript.items.some((i) => i.kind === "assistant"), "the turn's end")
  w.app.openAgent("a1")
  expect(w.app.viewing).toBe("a1")
  press(w.app, space)
  press(w.app, "escape")
  expect(w.app.viewing).toBe("a1")
  press(w.app, space)
  press(w.app, char("g"))
  press(w.app, char("s"))
  await waitFor(() => keysSent(w!).length === 1, "the chord")
  expect(keysSent(w)).toEqual(["ctrl+space g s"])
  expect(w.app.viewing).toBeUndefined()
})

const shown = (w: World, columns = 60, rows = 16) => frameText(screen(w.app, columns, rows))
