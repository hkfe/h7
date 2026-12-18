// The system clipboard, without opening any window: on Windows through
// user32 with Bun's FFI, on macOS `pbcopy`, on Linux `wl-copy` or `xclip`.
// Every call fails quietly (false) where there is no clipboard to use.

import { spawnSync } from "node:child_process"

export interface Clipboard {
  /** Puts `text` on the clipboard. False if it could not. */
  writeText(text: string): boolean
}

/** No clipboard: tests, and systems without one. */
export const NO_CLIPBOARD: Clipboard = { writeText: () => false }

const CF_UNICODETEXT = 13
const GMEM_MOVEABLE = 0x0002

/** Windows: OpenClipboard, EmptyClipboard, SetClipboardData(CF_UNICODETEXT). */
function windowsWrite(text: string): boolean {
  // Loaded on first use, so other systems and tests never load user32.
  const ffi = require("bun:ffi") as typeof import("bun:ffi")
  const { dlopen, FFIType, toArrayBuffer } = ffi
  const user32 = dlopen("user32.dll", {
    OpenClipboard: { args: [FFIType.ptr], returns: FFIType.i32 },
    EmptyClipboard: { args: [], returns: FFIType.i32 },
    SetClipboardData: { args: [FFIType.u32, FFIType.ptr], returns: FFIType.ptr },
    CloseClipboard: { args: [], returns: FFIType.i32 },
  })
  const kernel32 = dlopen("kernel32.dll", {
    GlobalAlloc: { args: [FFIType.u32, FFIType.u64], returns: FFIType.ptr },
    GlobalLock: { args: [FFIType.ptr], returns: FFIType.ptr },
    GlobalUnlock: { args: [FFIType.ptr], returns: FFIType.i32 },
    GlobalFree: { args: [FFIType.ptr], returns: FFIType.ptr },
  })
  try {
    const units = text.length + 1
    const bytes = units * 2
    const handle = kernel32.symbols.GlobalAlloc(GMEM_MOVEABLE, bytes)
    if (!handle) return false
    const at = kernel32.symbols.GlobalLock(handle)
    if (!at) {
      kernel32.symbols.GlobalFree(handle)
      return false
    }
    const view = new Uint16Array(toArrayBuffer(at, 0, bytes))
    for (let i = 0; i < text.length; i++) view[i] = text.charCodeAt(i)
    view[text.length] = 0
    kernel32.symbols.GlobalUnlock(handle)
    if (!user32.symbols.OpenClipboard(null)) {
      kernel32.symbols.GlobalFree(handle)
      return false
    }
    try {
      user32.symbols.EmptyClipboard()
      // Once set, the clipboard owns the memory.
      if (!user32.symbols.SetClipboardData(CF_UNICODETEXT, handle)) {
        kernel32.symbols.GlobalFree(handle)
        return false
      }
      return true
    } finally {
      user32.symbols.CloseClipboard()
    }
  } finally {
    user32.close()
    kernel32.close()
  }
}

/** A program that reads the text on its stdin; false if none ran. */
function pipeTo(program: string, args: string[], text: string): boolean {
  try {
    const run = spawnSync(program, args, { input: text, windowsHide: true, timeout: 2000 })
    return run.status === 0
  } catch {
    return false
  }
}

/** The clipboard of the system H7 runs on. */
export const SYSTEM_CLIPBOARD: Clipboard = {
  writeText(text) {
    try {
      if (process.platform === "win32") return windowsWrite(text)
      if (process.platform === "darwin") return pipeTo("pbcopy", [], text)
      return pipeTo("wl-copy", [], text) || pipeTo("xclip", ["-selection", "clipboard"], text)
    } catch {
      return false
    }
  },
}
