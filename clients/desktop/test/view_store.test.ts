// The views a window keeps: mounts, patches in rev order, unmounts, and
// the segments of a bar in their order.

import { describe, expect, test } from "bun:test"

import type { ViewNode } from "../src/protocol"
import { Views, applyOp, segmentKey } from "../src/view/store"

const text = (s: string, k?: string): ViewNode => ({ t: "Text", ...(k ? { k } : {}), p: { text: s } })
const row = (...c: ViewNode[]): ViewNode => ({ t: "Row", p: {}, c })

function mount(view: string, bar: string, order: number, tree: ViewNode) {
  return { type: "view.mount" as const, view, window: 1, surface: { kind: "segment" as const, bar, order }, rev: 1, tree }
}

describe("applyOp", () => {
  const tree = row(text("a", "a"), text("b", "b"), text("c", "c"))

  test("each op as h7-protocol applies it, on a copy", () => {
    expect(applyOp(tree, { op: "set", path: [1], props: { text: "B", color: "accent" } })?.c?.[1]?.p).toEqual({ text: "B", color: "accent" })
    expect(applyOp(text("x"), { op: "set", path: [], props: { text: null } })?.p).toEqual({})
    expect(applyOp(tree, { op: "insert", path: [], index: 3, node: text("d") })?.c?.map((n) => n.p.text)).toEqual(["a", "b", "c", "d"])
    expect(applyOp(tree, { op: "remove", path: [0] })?.c?.map((n) => n.k)).toEqual(["b", "c"])
    expect(applyOp(tree, { op: "move", path: [], from: 2, to: 0 })?.c?.map((n) => n.k)).toEqual(["c", "a", "b"])
    expect(applyOp(tree, { op: "replace", path: [], node: text("new") })).toEqual(text("new"))
    expect(applyOp(tree, { op: "replace", path: [2], node: text("z") })?.c?.[2]).toEqual(text("z"))
    // The tree given is never changed.
    expect(tree.c?.map((n) => n.k)).toEqual(["a", "b", "c"])
  })

  test("an op that does not fit is undefined", () => {
    expect(applyOp(tree, { op: "set", path: [9], props: {} })).toBeUndefined()
    expect(applyOp(tree, { op: "insert", path: [], index: 4, node: text("x") })).toBeUndefined()
    expect(applyOp(tree, { op: "remove", path: [] })).toBeUndefined()
    expect(applyOp(tree, { op: "remove", path: [3] })).toBeUndefined()
    expect(applyOp(tree, { op: "move", path: [], from: 0, to: 3 })).toBeUndefined()
    expect(applyOp(tree, { op: "replace", path: [0, 0], node: text("x") })).toBeUndefined()
  })
})

describe("Views", () => {
  test("a patch at the next rev applies; one that skips a rev or does not fit asks for a resync", () => {
    const views = new Views()
    expect(views.take(mount("git/branch#w1", "top", 0, text("main")))).toBeUndefined()
    const replace = (rev: number, s: string) => ({ type: "view.patch" as const, view: "git/branch#w1", rev, ops: [{ op: "replace" as const, path: [], node: text(s) }] })
    expect(views.take(replace(2, "feature"))).toBeUndefined()
    expect(views.get("git/branch#w1")).toMatchObject({ rev: 2, tree: text("feature") })
    // Rev 4 after 2: one was missed. The view stays as it was.
    expect(views.take(replace(4, "lost"))).toBe("git/branch#w1")
    expect(views.get("git/branch#w1")).toMatchObject({ rev: 2, tree: text("feature") })
    // Asked once: patches meanwhile are dropped, until the request fails.
    expect(views.take(replace(5, "lost too"))).toBeUndefined()
    views.resyncFailed("git/branch#w1")
    // An op that does not fit, and a patch of a view not mounted here.
    expect(views.take({ type: "view.patch", view: "git/branch#w1", rev: 3, ops: [{ op: "remove", path: [7] }] })).toBe("git/branch#w1")
    expect(views.take({ type: "view.patch", view: "other#w1", rev: 2, ops: [] })).toBe("other#w1")
    // The mount it asked for ends the wait: patches apply again.
    views.take(mount("git/branch#w1", "top", 0, text("feature")))
    expect(views.take(replace(2, "feature"))).toBeUndefined()
    expect(views.get("git/branch#w1")?.rev).toBe(2)
    // A new surface of the same kind moves it; the mount again resets the rev.
    expect(views.take({ type: "view.patch", view: "git/branch#w1", rev: 3, ops: [], surface: { kind: "segment", bar: "status", order: 5 } })).toBeUndefined()
    expect(views.segments("status").map((v) => v.view)).toEqual(["git/branch#w1"])
    views.take(mount("git/branch#w1", "top", 0, text("again")))
    expect(views.get("git/branch#w1")?.rev).toBe(1)
    views.take({ type: "view.unmount", view: "git/branch#w1" })
    expect(views.size).toBe(0)
  })

  test("a bar's segments go by order, then plugin name, then the rest of the id", () => {
    const views = new Views()
    views.take(mount("zed/a#w1", "status", 1, text("z")))
    views.take(mount("git/b#w1", "status", 5, text("g")))
    views.take(mount("git-lens/a#w1", "status", 5, text("l")))
    views.take(mount("git/a#w1", "status", 5, text("g")))
    views.take(mount("top/a#w1", "top", 0, text("t")))
    expect(views.segments("status").map((v) => v.view)).toEqual(["zed/a#w1", "git/a#w1", "git/b#w1", "git-lens/a#w1"])
    expect(views.segments("top").map((v) => v.view)).toEqual(["top/a#w1"])
    expect(views.segments("winbar")).toEqual([])
    expect(segmentKey(3, "git/branch#w1")).toEqual([3, "git", "branch#w1"])
    views.clear()
    expect(views.size).toBe(0)
  })
})
