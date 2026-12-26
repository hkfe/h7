// Times, counts and names in a few words, as the TUI writes them
// (clients/tui/src/ui/chrome.ts, state/picker.ts and view/tools.ts).

import { oneLine } from "./unseen"

/** 0.4s, 12s, 1:05. */
export function dur(ms: number): string {
  const s = Math.max(0, ms) / 1000
  if (s < 10) return `${s.toFixed(1)}s`
  if (s < 60) return `${Math.floor(s)}s`
  return `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`
}

/** `0:08`, `12:34`. */
export function clock(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000))
  return `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`
}

/** `1 more line`, `1,204 more lines`. */
export const count = (n: number, word: string) => `${n.toLocaleString("en-US")} ${word}${n === 1 ? "" : "s"}`

/** `292`, `1.5k`. */
export function tokens(n: number): string {
  return n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n)
}

/** `claude-opus-5-5[1m]` → `opus 5.5`, `claude-3-5-haiku-20241022` → `haiku 3.5`. */
export function shortModel(model: string | undefined): string {
  if (!model) return ""
  const name = model
    .toLowerCase()
    .replace(/\[.*\]$/, "")
    .replace(/^claude-/, "")
    .replace(/-\d{8}$/, "")
  const a = /^([a-z]+)-([\d-]+)$/.exec(name)
  if (a) return `${a[1]} ${a[2]!.replace(/-/g, ".")}`
  const b = /^([\d-]+)-([a-z]+)$/.exec(name)
  if (b) return `${b[2]} ${b[1]!.replace(/-/g, ".")}`
  return name
}

/** Names for the permission modes; the usual one is not called `default`, which beside the model would read as its. */
export function modeName(mode: string | undefined): string {
  const names: Record<string, string> = {
    default: "normal",
    acceptEdits: "accept edits",
    plan: "plan mode",
    auto: "auto mode",
    bypassPermissions: "bypass permissions",
  }
  return names[mode ?? "default"] ?? mode!
}

/** How long ago, in words for lists: now, 2m, 1h, yesterday, 3d, 2w. */
export function ago(time: string | number, now = Date.now()): string {
  const then = new Date(time).getTime()
  const secs = Number.isNaN(then) ? 0 : Math.max(0, Math.floor((now - then) / 1000))
  if (secs < 60) return "now"
  if (secs < 3600) return `${Math.floor(secs / 60)}m`
  if (secs < 86400) return `${Math.floor(secs / 3600)}h`
  if (secs < 2 * 86400) return "yesterday"
  if (secs < 14 * 86400) return `${Math.floor(secs / 86400)}d`
  return `${Math.floor(secs / (7 * 86400))}w`
}

/** The last part of a path, on any system, to read: `acme-api`. The page does not know the home folder, so it never writes `~`. */
export function base(path: string): string {
  return oneLine(path.split(/[\\/]/).filter(Boolean).pop() ?? path)
}
