import { expect, test } from "bun:test"
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { rememberChat, rememberedChat } from "../src/dev_window"

const DEV = { H7_DEV: "1" }

function home(): string {
  return mkdtempSync(join(tmpdir(), "h7-devwin-"))
}

test("a dev window reopens the chat it noted for its folder", () => {
  const dir = home()
  rememberChat(dir, "/w/proj", "chat-1", DEV)
  expect(rememberedChat(dir, "/w/proj", DEV)).toBe("chat-1")
  // The latest chat wins.
  rememberChat(dir, "/w/proj", "chat-2", DEV)
  expect(rememberedChat(dir, "/w/proj", DEV)).toBe("chat-2")
  expect(existsSync(join(dir, "dev-window.json.tmp"))).toBe(false)
})

test("another folder's note is not this one's", () => {
  const dir = home()
  rememberChat(dir, "/w/proj", "chat-1", DEV)
  expect(rememberedChat(dir, "/w/other", DEV)).toBeUndefined()
})

test("a real window never reads or writes the note", () => {
  const dir = home()
  rememberChat(dir, "/w/proj", "chat-1", {})
  expect(existsSync(join(dir, "dev-window.json"))).toBe(false)
  writeFileSync(join(dir, "dev-window.json"), JSON.stringify({ cwd: "/w/proj", chat_id: "chat-1" }))
  expect(rememberedChat(dir, "/w/proj", {})).toBeUndefined()
  expect(rememberedChat(dir, "/w/proj", { H7_DEV: "0" })).toBeUndefined()
})

test("a broken or missing note opens a new chat", () => {
  const dir = home()
  expect(rememberedChat(dir, "/w/proj", DEV)).toBeUndefined()
  writeFileSync(join(dir, "dev-window.json"), "{not json")
  expect(rememberedChat(dir, "/w/proj", DEV)).toBeUndefined()
  writeFileSync(join(dir, "dev-window.json"), JSON.stringify({ cwd: "/w/proj", chat_id: 7 }))
  expect(rememberedChat(dir, "/w/proj", DEV)).toBeUndefined()
})

test("a dev home that is gone only loses the reopen", () => {
  const dir = home()
  rmSync(dir, { recursive: true, force: true })
  expect(() => rememberChat(dir, "/w/proj", "chat-1", DEV)).not.toThrow()
  expect(existsSync(dir)).toBe(false)
})
