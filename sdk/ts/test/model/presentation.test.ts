import { expect, test } from "bun:test"

import { create } from "@bufbuild/protobuf"
import { forWindow, IDLE_SCREEN_MS, type MountView, mountOf, NOTE_CAP, Presentation, shownNow, TOAST_SHOW_MS, Tone } from "@h7/client"

import { NoteSchema } from "../../src/gen/pb/h7/svc/intents_pb.js"
import { UiShow, UiSlot } from "../../src/gen/pb/h7/svc/plugins_pb.js"
import { fakeClock } from "../../src/testing/clock"
import { apply, newReplica, node } from "../support/catalog"

const ME = "h7://you/laptop/client/tui-1"
const PHONE = "h7://you/laptop/client/phone-1"
const T1 = "h7://you/laptop/thread/t1"
const T2 = "h7://you/laptop/thread/t2"
const GIT = "h7://you/laptop/plugin/git"

function mount(id: string, slot: MountView["slot"], extra: Partial<MountView> = {}): MountView {
  return {
    address: `${GIT}/ui/${id}`,
    plugin: GIT,
    pluginName: "git",
    id,
    slot,
    show: "listed",
    title: id,
    order: 0,
    target: "",
    at: 0,
    root: undefined,
    problem: "",
    client: "",
    ...extra,
  }
}

const ids = (ms: readonly MountView[]) => ms.map((m) => m.id)
const note = (text: string) => create(NoteSchema, { text, tone: Tone.NORMAL, ttlMs: 0 })

test("a mount for another window is not shown; one for this window or every window is", () => {
  const all = [mount("mine", "sidebar", { client: ME }), mount("phone", "sidebar", { client: PHONE }), mount("all", "sidebar")]
  expect(ids(shownNow(all, { client: ME, thread: T1 }))).toEqual(["mine", "all"])
  expect(ids(shownNow(all, { client: PHONE }))).toEqual(["phone", "all"])
  // A view built without a client, as an older caller builds one, is for every window.
  const { client: _c, ...unset } = mount("unset", "sidebar")
  expect(forWindow(unset, { client: ME })).toBe(true)
})

test("a status mount with a target, a decoration and a card show only on their thread", () => {
  const all = [mount("status", "status"), mount("status-t1", "status", { target: T1 }), mount("deco", "decoration", { target: T1 }), mount("card", "card", { target: T2 }), mount("stray", "card")]
  expect(ids(shownNow(all, { client: ME, thread: T1 }))).toEqual(["status", "status-t1", "deco"])
  expect(ids(shownNow(all, { client: ME, thread: T2 }))).toEqual(["status", "card"])
  expect(ids(shownNow(all, { client: ME }))).toEqual(["status"])
  expect(forWindow(mount("screen", "screen", { client: ME }), { client: ME })).toBe(true)
})

test("a Mount's client prop reads into the view, unset as every window", () => {
  const r = newReplica()
  apply(r, [...node(`${GIT}/ui/a`, "Mount", { slot: UiSlot.SCREEN, show: UiShow.NOW, client: PHONE }), ...node(`${GIT}/ui/b`, "Mount", { slot: UiSlot.SIDEBAR })])
  expect(mountOf(r.node(`${GIT}/ui/a`)!)!.client).toBe(PHONE)
  expect(mountOf(r.node(`${GIT}/ui/b`)!)!.client).toBe("")
})

test("a now screen covers the window until dismissed; it shows again when reopened or mounted anew", () => {
  const p = new Presentation({ client: ME, thread: T1 }, { clock: fakeClock() })
  const now = mount("welcome", "screen", { show: "now" })
  const theirs = mount("theirs", "screen", { show: "now", client: PHONE })
  p.update([theirs, now])
  expect(p.nowScreen()?.id).toBe("welcome")
  p.dismiss(now.address)
  expect(p.nowScreen()).toBeUndefined()
  p.reopen(now.address)
  expect(p.nowScreen()?.id).toBe("welcome")
  p.dismiss(now.address)
  p.update([now])
  expect(p.nowScreen()).toBeUndefined()
  // Unmounted, then mounted again: a new screen.
  p.update([])
  p.update([now])
  expect(p.nowScreen()?.id).toBe("welcome")
})

test("an idle screen shows after IDLE_SCREEN_MS without input; input restarts the wait and closes it", () => {
  const clock = fakeClock()
  const p = new Presentation({ client: ME }, { clock })
  let fired = 0
  p.changed.connect(() => fired++)
  p.update([mount("saver", "screen", { show: "idle" })])
  clock.advance(IDLE_SCREEN_MS - 1)
  expect(p.input()).toBe(false)
  clock.advance(IDLE_SCREEN_MS - 1)
  expect(p.idleScreen()).toBeUndefined()
  clock.advance(1)
  expect(p.idleScreen()?.id).toBe("saver")
  fired = 0
  // The input that closes it does nothing else.
  expect(p.input()).toBe(true)
  expect(p.idleScreen()).toBeUndefined()
  expect(fired).toBe(1)
  expect(p.input()).toBe(false)
})

test("a busy window is never idle; idle time counts from when it stops being busy", () => {
  const clock = fakeClock()
  const p = new Presentation({ client: ME }, { clock })
  p.update([mount("saver", "screen", { show: "idle" })])
  p.busy(true)
  clock.advance(IDLE_SCREEN_MS * 3)
  expect(p.idleScreen()).toBeUndefined()
  p.busy(false)
  clock.advance(IDLE_SCREEN_MS - 1)
  expect(p.idleScreen()).toBeUndefined()
  clock.advance(1)
  expect(p.idleScreen()?.id).toBe("saver")
  // It goes when its mount goes.
  p.update([])
  expect(p.idleScreen()).toBeUndefined()
  p.dispose()
  expect(clock.pending).toBe(0)
})

test("no idle screen mounted: no timer runs", () => {
  const clock = fakeClock()
  const p = new Presentation({ client: ME }, { clock })
  p.update([mount("panel", "screen")])
  expect(clock.pending).toBe(0)
  clock.advance(IDLE_SCREEN_MS)
  expect(p.idleScreen()).toBeUndefined()
})

test("notes and toast mounts are one queue: each for its time, oldest first, at most four", () => {
  const clock = fakeClock()
  const p = new Presentation({ client: ME }, { clock })
  const toastOf = (t: ReturnType<Presentation["toasts"]>[number]) => (t.kind === "note" ? t.toast.text : t.mount.id)
  p.notes.push(note("n1"))
  clock.advance(10)
  p.update([mount("t1", "toast")])
  clock.advance(10)
  p.notes.push(note("n2"))
  expect(p.toasts().map(toastOf)).toEqual(["n1", "t1", "n2"])
  clock.advance(10)
  p.notes.push(note("n3"))
  clock.advance(10)
  p.notes.push(note("n4"))
  expect(p.toasts()).toHaveLength(NOTE_CAP)
  expect(p.toasts().map(toastOf)).toEqual(["t1", "n2", "n3", "n4"])
  // The toast mount goes TOAST_SHOW_MS after it was first seen, though still mounted.
  clock.advance(TOAST_SHOW_MS - 30)
  expect(p.toasts().map(toastOf)).toEqual(["n2", "n3", "n4"])
})

test("a dismissed toast mount goes until mounted anew; one with the keys stays past its time", () => {
  const clock = fakeClock()
  const p = new Presentation({ client: ME }, { clock })
  const a = mount("a", "toast")
  const b = mount("b", "toast")
  p.update([a, b])
  p.dismiss(a.address)
  expect(p.toasts().map((t) => (t.kind === "mount" ? t.mount.id : ""))).toEqual(["b"])
  p.keep(b.address)
  clock.advance(TOAST_SHOW_MS * 2)
  expect(p.toasts().map((t) => (t.kind === "mount" ? t.mount.id : ""))).toEqual(["b"])
  p.keep(undefined)
  expect(p.toasts()).toEqual([])
  p.update([])
  p.update([a])
  expect(p.toasts().map((t) => (t.kind === "mount" ? t.mount.id : ""))).toEqual(["a"])
})

test("switching threads changes which targeted mounts show", () => {
  const p = new Presentation({ client: ME, thread: T1 }, { clock: fakeClock() })
  p.update([mount("s", "status", { target: T2 })])
  expect(p.shown()).toEqual([])
  p.setWindow({ client: ME, thread: T2 })
  expect(ids(p.shown())).toEqual(["s"])
})
