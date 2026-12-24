// The size of everything in the window (ctrl+plus, ctrl+minus, ctrl+0), for
// whoever needs larger text. The Rust core sets it, and the page keeps it
// for the next start.

import type { Native } from "../connection/native"
import type { App } from "./app"

/** In percent. The first and the last are the core's limits (`SIZES` in src-tauri/src/commands.rs). */
export const SIZES = [80, 90, 100, 110, 125, 150, 175, 200]
const USUAL = 100

const KEPT = "h7.zoom"

/** The size kept from before; the usual one if none is, or no such size. */
export function keptSize(): number {
  const kept = Number(globalThis.localStorage?.getItem(KEPT))
  return SIZES.includes(kept) ? kept : USUAL
}

/** This window's size, which may not be the one kept: another window may have changed that since. */
let shown: number | undefined

/** One size up (1) or down (-1), or back to the usual one (0). It never rejects: a failure is told. */
export async function resize({ native, tells }: Pick<App, "native" | "tells">, by: 1 | -1 | 0): Promise<void> {
  const now = shown ?? keptSize()
  const next = by === 0 ? USUAL : (SIZES[SIZES.indexOf(now) + by] ?? now)
  try {
    // First, as the next press may come before the answer.
    shown = next
    localStorage.setItem(KEPT, String(next))
    await native.zoom?.(next)
    tells.tell(`Size ${next}%`)
  } catch (error) {
    shown = now
    globalThis.localStorage?.setItem(KEPT, String(now))
    tells.tell(`Could not change the size: ${(error as Error).message}`, "warn")
  }
}

/** Shows the window as it was sized last. */
export async function restoreSize(native: Native): Promise<void> {
  const size = (shown = keptSize())
  // At a failure it is the usual size, which can be read too.
  if (size !== USUAL) await native.zoom?.(size).catch(() => void (shown = USUAL))
}
