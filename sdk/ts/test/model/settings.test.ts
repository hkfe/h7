import { create } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import {
  type FormOption,
  layerValue,
  OptionForm,
  OptionKind,
  originOf,
  resetRequest,
  saveThreadSettings,
  SettingLayer,
  settingsFor,
  takesLayer,
} from "@h7/client"
import { LayerValueSchema, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"

const THREAD = "h7://you/laptop/thread/t1"

const layer = (l: SettingLayer, value?: string) => create(LayerValueSchema, value === undefined ? { layer: l } : { layer: l, value })

function option(id: string, layers: SettingLayer[], value?: string): FormOption {
  const o = create(OptionSchema, {
    id,
    label: id,
    kind: OptionKind.TEXT,
    enabled: true,
    source: "plugin:notes",
    layers: [...layers.map((l) => layer(l)), layer(SettingLayer.GLOBAL, value)],
    ...(value === undefined ? {} : { value, origin: SettingLayer.GLOBAL }),
  })
  return { ...o, kind: o.kind }
}

const STYLE = option("notes/style", [SettingLayer.THREAD, SettingLayer.FOLDER], "short")
const DAYS = option("notes/days", [])

test("a setting says which layers may set it and where its value comes from", () => {
  expect(takesLayer(STYLE, SettingLayer.THREAD)).toBe(true)
  expect(takesLayer(STYLE, SettingLayer.FOLDER)).toBe(true)
  expect(takesLayer(DAYS, SettingLayer.THREAD)).toBe(false)
  expect(originOf(STYLE)).toBe(SettingLayer.GLOBAL)
  expect(originOf(DAYS)).toBeUndefined()
  expect(layerValue(STYLE, SettingLayer.GLOBAL)).toBe("short")
  expect(layerValue(STYLE, SettingLayer.THREAD)).toBeUndefined()
})

test("a thread's own value wins only where the setting takes the thread layer", () => {
  const seen = settingsFor([STYLE, DAYS], { "notes/style": "long", "notes/days": "7", effort: "high" })
  expect(seen.map((o) => o.id)).toEqual(["notes/style", "notes/days"])
  const style = seen[0]!
  expect(style.value).toBe("long")
  expect(originOf(style)).toBe(SettingLayer.THREAD)
  expect(layerValue(style, SettingLayer.THREAD)).toBe("long")
  expect(layerValue(style, SettingLayer.GLOBAL)).toBe("short")
  // days takes no thread value: the server's own is kept.
  expect(seen[1]).toBe(DAYS)
  // Another thread sets nothing: the global value holds.
  expect(settingsFor([STYLE], {})[0]).toBe(STYLE)
})

test("reset clears one layer", () => {
  expect(resetRequest("notes/style", SettingLayer.THREAD, THREAD)).toEqual({
    id: "notes/style",
    value: "",
    layer: SettingLayer.THREAD,
    thread: THREAD,
  })
  expect(resetRequest("notes/style", SettingLayer.GLOBAL)).toEqual({ id: "notes/style", value: "", layer: SettingLayer.GLOBAL })
})

test("a thread's settings are sent in the thread layer, and only those a thread may set", async () => {
  const form = new OptionForm(settingsFor([STYLE, DAYS], {}))
  form.activate()
  for (const c of "x") form.typeChar(c)
  form.commit()
  form.moveBy(1)
  form.activate()
  form.typeChar("9")
  form.commit()
  const sent: unknown[] = []
  const results = await saveThreadSettings(form, THREAD, {
    set: async (r) => {
      sent.push(r)
    },
  })
  expect(sent).toEqual([{ id: "notes/style", value: "shortx", layer: SettingLayer.THREAD, thread: THREAD }])
  expect(results).toEqual([{ id: "notes/style", value: "shortx", ok: true }])
})
