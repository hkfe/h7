// What goes to the bundled plugins' floats and screens (state/surfaces.ts):
// one event at a time, the newest value, and the key that acts on it last.

import { expect, test } from "bun:test"

import type { ViewNode, ViewSurface } from "../src/protocol"
import type { App } from "../src/state/app"
import { knownOf, nameOf, Surfaces } from "../src/state/surfaces"
import { Watch } from "../src/state/watch"
import { edited, fieldOf } from "../src/view/forms"
import { selects } from "../src/view/collections"
import { Views } from "../src/view/store"
import { waitFor } from "./helpers"

const VIEW = "chats/rename#w1#float"
const field = (value: string): ViewNode => ({ t: "TextField", p: { label: "Name", value } })

/** The float of `/rename` with a server that answers when told to: with a result, or an error to refuse. */
function stage() {
  const views = new Views()
  const sent: { event: string; value?: unknown; rev: number }[] = []
  const told: string[] = []
  const answers: ((result: { stale?: boolean } | Error) => void)[] = []
  const request = (m: { event: string; value?: unknown; rev: number }) => {
    sent.push({ event: m.event, value: m.value, rev: m.rev })
    return new Promise((resolve, reject) => answers.push((result) => (result instanceof Error ? reject(result) : resolve(result))))
  }
  const surfaces = new Surfaces({ views, session: { watch: new Watch(), info: { session_id: "s1" } },  viewsWatch: { changed() {} }, link: { request }, tells: { tell: (said: string) => told.push(said) } } as unknown as App)
  const mount = () => {
    const message = { type: "view.mount" as const, view: VIEW, window: 1, surface: { kind: "float" as const, focus: true, keys: ["enter"] }, rev: 1, tree: field("") }
    views.take(message)
    surfaces.viewed(message)
  }
  const patch = (rev: number, value: string) => {
    const message = { type: "view.patch" as const, view: VIEW, rev, ops: [{ op: "replace" as const, path: [], node: field(value) }] }
    views.take(message)
    surfaces.viewed(message)
  }
  const type = (value: string) => surfaces.act(VIEW, edited([], fieldOf("TextField", field("").p)!, value))
  mount()
  return { views, surfaces, sent, told, answers, mount, patch, type, shown: () => views.get(VIEW)!.tree.p.value }
}

test("fast typing sends its newest value, again when the view changed, and Enter after it", async () => {
  const s = stage()
  for (const value of ["a", "ab", "abc"]) s.type(value)
  s.surfaces.press(VIEW, "enter")
  expect(s.sent).toEqual([{ event: "change", value: "a", rev: 1 }])
  s.patch(2, "a")
  expect(s.shown()).toBe("abc")
  s.answers[0]!({})
  await waitFor(() => s.sent.length === 2)
  expect(s.sent[1]).toEqual({ event: "change", value: "abc", rev: 2 })
  s.patch(3, "a")
  s.answers[1]!({ stale: true })
  await waitFor(() => s.sent.length === 3)
  expect(s.sent[2]).toEqual({ event: "change", value: "abc", rev: 3 })
  s.answers[2]!({})
  await waitFor(() => s.sent.length === 4)
  expect(s.sent[3]).toEqual({ event: "key", value: "enter", rev: 3 })
})

test("a value that is refused stays, and Enter waits until the plugin has it", async () => {
  const s = stage()
  s.type("too long")
  s.surfaces.press(VIEW, "enter")
  s.answers[0]!(new Error("the app may not do this here"))
  await waitFor(() => s.told.length === 1)
  expect(s.sent.map(({ event }) => event)).toEqual(["change"])
  // The plugin draws the view again, with the value it has.
  s.patch(2, "")
  expect(s.shown()).toBe("too long")
  s.surfaces.press(VIEW, "enter")
  expect(s.sent[1]).toEqual({ event: "change", value: "too long", rev: 2 })
  s.answers[1]!(new Error("the app may not do this here"))
  await waitFor(() => s.told.length === 2)
  expect(s.sent.length).toBe(2)
  s.type("short")
  s.surfaces.press(VIEW, "enter")
  s.answers[2]!({})
  await waitFor(() => s.sent.length === 4)
  expect(s.sent.slice(2).map(({ event, value }) => [event, value])).toEqual([["change", "short"], ["key", "enter"]])
})

test("a value that stays stale goes again before Enter, and not to a view opened anew", async () => {
  const s = stage()
  s.type("Rows")
  for (let i = 0; i < 3; i++) {
    await waitFor(() => s.answers.length === i + 1)
    s.answers[i]!({ stale: true })
  }
  await waitFor(() => s.told.length === 1)
  s.surfaces.press(VIEW, "enter")
  s.answers[3]!({})
  await waitFor(() => s.sent.length === 5)
  expect(s.sent.slice(3).map(({ event }) => event)).toEqual(["change", "key"])
  s.answers[4]!({})
  s.type("Lines")
  await waitFor(() => s.answers.length === 6)
  s.answers[5]!(new Error("no"))
  await waitFor(() => s.told.length === 2)
  s.mount()
  expect(s.shown()).toBe("")
  s.surfaces.press(VIEW, "enter")
  expect(s.sent.at(-1)!.event).toBe("key")
})

test("what waited for a view does not go to the one opened after it", async () => {
  const s = stage()
  s.type("a")
  s.surfaces.press(VIEW, "enter")
  s.mount()
  s.answers[0]!({})
  s.type("b")
  await waitFor(() => s.sent.length === 2)
  expect(s.sent[1]).toEqual({ event: "change", value: "b", rev: 1 })
  s.answers[1]!({})
  await Promise.resolve()
  expect(s.sent.length).toBe(2)
  expect(s.told).toEqual([])
})

/** The page's state for `Surfaces`, on views a test mounts; every event is answered at once. */
function page(refuse?: string) {
  const views = new Views()
  const sent: unknown[] = []
  const told: string[] = []
  const session = { watch: new Watch(), info: { session_id: "s1" } as { session_id: string } | undefined, viewing: undefined as string | undefined }
  const link = {
    request: (m: { event: string; value?: unknown }) => {
      sent.push(m.value === undefined ? m.event : `${m.event} ${String(m.value)}`)
      return refuse === undefined ? Promise.resolve({}) : Promise.reject(new Error(refuse))
    },
  }
  const surfaces = new Surfaces({ views, viewsWatch: { changed() {} }, session, link, tells: { tell: (said: string) => told.push(said) } } as unknown as App)
  const mount = (name: string, surface: ViewSurface, tree: ViewNode = field(""), resynced = false) => {
    const message = { type: "view.mount" as const, view: `${name}#w1#float`, window: 1, surface, rev: 1, tree }
    views.take(message)
    surfaces.viewed(message, resynced)
  }
  return { views, session, surfaces, sent, told, mount, open: () => surfaces.open.map(({ view }) => nameOf(view)) }
}

const float = (...keys: string[]): ViewSurface => ({ kind: "float", focus: true, keys })
const screen = (...keys: string[]): ViewSurface => ({ kind: "screen", keys })
const table: ViewNode = { t: "Table", p: { rows: [{ id: "a", cells: {} }] } }

test("a screen is over every float, and the newest of each is over the others", () => {
  const p = page()
  p.mount("usage/usage", screen())
  p.mount("worktrees/worktrees", float())
  p.mount("usage/turns", screen())
  p.mount("backend/pick", float())
  expect(p.open()).toEqual(["worktrees/worktrees", "backend/pick", "usage/usage", "usage/turns"])
  p.surfaces.closeAll()
  expect(p.open()).toEqual([])
  expect(p.sent).toEqual(["key esc", "key esc", "key esc", "key esc"])
})

test("only a key the plugin asked for, and this window may send, is sent", () => {
  const p = page()
  p.mount("usage/usage", screen("tab", "x"))
  for (const key of ["tab", "enter", "x"]) p.surfaces.press("usage/usage#w1#float", key)
  expect(p.sent).toEqual(["key tab"])
})

test("a chosen row is an Enter, a row's own event, or nothing, as the view has it", async () => {
  const p = page()
  const choose = { path: [], event: { event: "activate" as const, value: "a" } }
  p.mount("usage/turns", screen(), table)
  p.surfaces.act("usage/turns#w1#float", choose)
  p.mount("backend/pick", float("enter"), table)
  p.surfaces.act("backend/pick#w1#float", choose)
  p.mount("worktrees/worktrees", float(), table)
  p.surfaces.act("worktrees/worktrees#w1#float", choose)
  expect(p.sent).toEqual(["key enter", "activate a"])
})

test("a second Enter while one waits is none", async () => {
  const s = stage()
  s.surfaces.press(VIEW, "enter")
  s.surfaces.press(VIEW, "enter")
  s.answers[0]!({})
  await Bun.sleep(0)
  expect(s.sent.length).toBe(1)
})

test("the user's own no is not told again, another refusal is", async () => {
  for (const [said, told] of [["declined in the system's dialog", 0], ["the plugin is gone", 1]] as const) {
    const p = page(said)
    p.mount("backend/pick", float("enter"))
    p.surfaces.press("backend/pick#w1#float", "enter")
    await waitFor(() => p.sent.length === 1)
    await Bun.sleep(0)
    expect(p.told.length).toBe(told)
    expect(p.open()).toEqual(["backend/pick"])
  }
})

test("a selection that waited behind an Enter is sent after a no, and one refused gives way to the plugin's", async () => {
  const views = new Views()
  const sent: unknown[] = []
  const answers: ((error?: Error) => void)[] = []
  const request = (m: { value?: unknown }) => (sent.push(m.value), new Promise((resolve, reject) => answers.push((error) => (error ? reject(error) : resolve({})))))
  const surfaces = new Surfaces({ views, viewsWatch: { changed() {} }, session: { watch: new Watch(), info: { session_id: "s1" } }, link: { request }, tells: { tell() {} } } as unknown as App)
  const id = "backend/pick#w1#float"
  const tree = (selected: string): ViewNode => ({ t: "List", p: { items: [{ id: "a" }, { id: "b" }, { id: "c" }], selected } })
  const mount = { type: "view.mount" as const, view: id, window: 1, surface: float("enter"), rev: 1, tree: tree("b") }
  views.take(mount)
  surfaces.viewed(mount)
  const shown = () => views.get(id)!.tree.p.selected
  surfaces.press(id, "enter")
  surfaces.act(id, selects([], "c"))
  answers[0]!(new Error("declined in the system's dialog"))
  await waitFor(() => sent.length === 2)
  expect(sent).toEqual(["enter", "c"])
  answers[1]!(new Error("no such row"))
  await Bun.sleep(0)
  expect(shown()).toBe("c")
  const patch = { type: "view.patch" as const, view: id, rev: 2, ops: [{ op: "replace" as const, path: [], node: tree("b") }] }
  views.take(patch)
  surfaces.viewed(patch)
  expect(shown()).toBe("b")
  surfaces.press(id, "enter")
  expect(sent).toEqual(["enter", "c", "enter"])
})

test("a view about a thread is about the one its command ran in, and closes with it", () => {
  const p = page()
  p.surfaces.runs("rename", "s1")
  p.mount("chats/rename", float("enter"))
  p.mount("worktrees/worktrees", float())
  p.session.info = { session_id: "s2" }
  p.session.watch.changed()
  expect(p.open()).toEqual(["worktrees/worktrees"])
  // It was run in the thread before this one: too late.
  p.mount("chats/rename", float("enter"))
  expect(p.open()).toEqual(["worktrees/worktrees"])
  p.surfaces.runs("rename", "s2")
  p.mount("chats/rename", float("enter"))
  expect(p.open()).toContain("chats/rename")
  p.session.viewing = "agent"
  p.session.watch.changed()
  expect(p.open()).toEqual(["worktrees/worktrees"])
})

test("a view mounted again as it was keeps its thread and what waits", () => {
  const p = page()
  p.mount("chats/rename", float("enter"))
  p.surfaces.runs("rename", "s9")
  p.mount("chats/rename", float("enter"), field("a"), true)
  expect(p.open()).toEqual(["chats/rename"])
})

test("what this window does not show is closed and told, a split too", () => {
  const p = page()
  p.mount("other/side", { kind: "split", side: "right" })
  p.mount("agents/float", float())
  // By its kind, not by its id, which ends the same.
  p.mount("chats/rename", screen())
  expect(p.sent).toEqual(["key esc", "key esc", "key esc"])
  expect(p.told.length).toBe(3)
  expect(p.told[0]).toBe("This window does not show what the plugin other opened: open it in the terminal window")
  expect(p.views.splits()).toEqual([])
})

test("a view of the user's own plugin shows, with every key it asked for and a press on a row as that", () => {
  const p = page()
  p.mount("notes/list", float("enter", "x"), table)
  p.mount("notes/page", screen("y"), table)
  expect(p.open()).toEqual(["notes/list", "notes/page"])
  const [list] = p.surfaces.open
  expect(knownOf(list!)).toMatchObject({ kind: "float", name: "notes" })
  for (const key of ["x", "y"]) p.surfaces.press("notes/list#w1#float", key)
  p.surfaces.act("notes/list#w1#float", { path: [], event: { event: "activate", value: "a" } })
  p.surfaces.press("notes/page#w1#float", "y")
  expect(p.sent).toEqual(["key x", "key y"])
  expect(p.told).toEqual([])
})
