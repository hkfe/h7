import { describe, expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { mkdtempSync, realpathSync } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { join } from "node:path"

import { canonicalHome, h7Home, pipeName, serverAddress } from "../../../protocol/ts/address"
import { encode, LineReader, MAX_LINE } from "../../../protocol/ts/lines"
import type { ClientMessage, ServerMessage } from "../src/protocol"

const client: ClientMessage[] = [
  { type: "hello", id: 1, protocol: 2, client: "h7-tui", version: "0.1.0" },
  { type: "chats.list", id: 2, cwd: "/w", scope: "here" },
  { type: "session.open", id: 3, cwd: "/w" },
  { type: "session.open", id: 4, chat_id: "c1", cwd: "/w" },
  { type: "session.open", id: 5, session_id: "s1", chat_id: "c1", cwd: "/w" },
  { type: "session.detach", id: 6, session_id: "s1" },
  { type: "session.send", id: 7, session_id: "s1", text: "hi\nthere" },
  { type: "session.approve", id: 8, session_id: "s1", request_id: "r", decision: "allow", input: { a: 1 } },
  { type: "session.approve", id: 9, session_id: "s1", request_id: "r", decision: "deny", reason: "no" },
  { type: "session.answer", id: 10, session_id: "s1", request_id: "q", answers: { "Which?": "Red" } },
  { type: "session.interrupt", id: 11, session_id: "s1" },
  { type: "session.set_model", id: 12, session_id: "s1", model: "haiku" },
  { type: "session.set_mode", id: 13, session_id: "s1", mode: "plan" },
  { type: "sessions.list", id: 14 },
  { type: "commands.list", id: 15, cwd: "/w" },
  { type: "command.run", id: 16, session_id: "s1", cwd: "/w", name: "model", args: "haiku" },
  { type: "ui.reply", id: 17, ui_id: "u1", value: null },
  { type: "ui.reply", id: 19, ui_id: "u2", value: 2 },
  { type: "server.stop", id: 18 },
]

const server: ServerMessage[] = [
  { type: "hello_ok", id: 1, protocol: 2, server_version: "0.1.0", epoch: 3 },
  { type: "error", id: 1, code: "protocol_mismatch", message: "no" },
  { type: "ok", id: 7, result: { handled: false } },
  { type: "event", session_id: "s1", seq: 1, event: { kind: "text_delta", text: "…" } },
  {
    type: "event",
    session_id: "s1",
    seq: 2,
    event: { kind: "turn_ended", usage: {}, cost_usd: 0.1, duration_ms: 5, context_used: 1, context_window: 2 },
  },
  { type: "event", session_id: "s1", seq: 3, event: { kind: "status", model: "m", mode: "default", busy: true } },
  { type: "event", session_id: "s1", seq: 4, event: { kind: "approval_cancelled", request_id: "r" } },
  { type: "error", code: "bad_request", message: "not JSON" },
  { type: "ui", ui_id: "u1", piece: { kind: "status", key: "k", text: "on", style: { fg: "green", bold: true } } },
  { type: "ui", ui_id: "u2", session_id: "s1", piece: { kind: "pick", title: "T", options: [{ label: "a" }] } },
  { type: "ui", ui_id: "u3", piece: { kind: "panel", key: "p", title: "P", lines: [[{ text: "x", style: { dim: true } }]] } },
  { type: "ui", ui_id: "u4", piece: { kind: "action", name: "clear_screen" } },
]

describe("messages", () => {
  test("every message is one JSON line that decodes to itself", () => {
    for (const message of [...client, ...server]) {
      const line = encode(message)
      expect(line.endsWith("\n")).toBe(true)
      expect(line.slice(0, -1)).not.toContain("\n")
      expect(JSON.parse(line)).toEqual(message)
    }
  })

  test("field names are the spec's", () => {
    expect(encode(client[7])).toBe(
      '{"type":"session.approve","id":8,"session_id":"s1","request_id":"r","decision":"allow","input":{"a":1}}\n',
    )
  })
})

describe("framing", () => {
  test("lines split across chunks and several in one chunk", () => {
    const reader = new LineReader()
    expect(reader.push(Buffer.from('{"a":'))).toEqual([])
    expect(reader.push(Buffer.from('1}\n{"b":2}\r\n{"c"'))).toEqual(['{"a":1}', '{"b":2}'])
    expect(reader.push(Buffer.from(":3}\n"))).toEqual(['{"c":3}'])
  })

  test("a multi-byte character split between chunks survives", () => {
    const reader = new LineReader()
    const bytes = Buffer.from('"é"\n')
    expect(reader.push(bytes.subarray(0, 2))).toEqual([])
    expect(reader.push(bytes.subarray(2))).toEqual(['"é"'])
  })

  test("a line over 16 MiB is an error", () => {
    const reader = new LineReader()
    const big = Buffer.alloc(1024 * 1024, 97)
    expect(() => {
      for (let i = 0; i <= MAX_LINE / big.length; i++) reader.push(big)
    }).toThrow("16 MiB")
  })
})

describe("address", () => {
  test("the home is H7_HOME, else ~/.h7", () => {
    expect(h7Home({ H7_HOME: "/x" })).toBe("/x")
    expect(h7Home({})).toBe(join(homedir(), ".h7"))
  })

  test("the pipe name is h7-protocol's", () => {
    expect(pipeName("C:\\Users\\me\\.h7")).toBe("\\\\.\\pipe\\h7-c48c9deae24f")
    expect(pipeName("c:\\users\\ME\\.H7")).toBe(pipeName("C:\\Users\\me\\.h7"))
  })

  test("Windows hashes the lowercased canonical home; Unix uses a socket in it", () => {
    const home = mkdtempSync(join(tmpdir(), "h7-addr-"))
    const canonical = realpathSync.native(home)
    expect(canonicalHome(home)).toBe(canonical)
    const hash = createHash("sha256").update(canonical.toLowerCase()).digest("hex").slice(0, 12)
    expect(serverAddress(home, "win32")).toBe(`\\\\.\\pipe\\h7-${hash}`)
    expect(serverAddress(home, "linux")).toBe(join(canonical, "h7.sock"))
  })
})
