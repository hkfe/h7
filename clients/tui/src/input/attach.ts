// What goes with a message besides its text: images as `[Image #N]`
// chips, files as `@path`. An image comes from the clipboard (Ctrl+V or
// Alt+V) or from a pasted or dropped path; any other file's path goes in
// as `@path`, which Claude reads itself. `@` completes paths in the folder.

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs"
import { isAbsolute, join, relative, sep } from "node:path"

/** An image for a message: its media type and its bytes, base64. */
export interface Image {
  media_type: string
  data: string
}

/**
 * The largest image a message takes, as base64 (the server checks it too):
 * the API's 5 MiB limit is on the base64, so the image can be 3.75 MiB.
 */
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024

const IMAGE_TYPES: Record<string, string> = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
}

/** An image's media type from its first bytes, or undefined. */
export function sniff(bytes: Uint8Array): string | undefined {
  const starts = (...b: number[]) => b.every((v, i) => bytes[i] === v)
  if (starts(0x89, 0x50, 0x4e, 0x47)) return "image/png"
  if (starts(0xff, 0xd8, 0xff)) return "image/jpeg"
  if (starts(0x47, 0x49, 0x46, 0x38)) return "image/gif"
  if (starts(0x52, 0x49, 0x46, 0x46) && bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50) return "image/webp"
  return undefined
}

/** The most pixels an image may have on a side: the API refuses a larger one. */
export const MAX_IMAGE_SIDE = 8000

/** An image's width and height from its header, or undefined when it cannot tell. */
export function dimensions(bytes: Uint8Array, media_type: string): [number, number] | undefined {
  const at = (i: number) => bytes[i] ?? 0
  const be16 = (i: number) => (at(i) << 8) | at(i + 1)
  const le16 = (i: number) => at(i) | (at(i + 1) << 8)
  const be32 = (i: number) => ((at(i) << 24) >>> 0) + (at(i + 1) << 16) + (at(i + 2) << 8) + at(i + 3)
  const le24 = (i: number) => at(i) | (at(i + 1) << 8) | (at(i + 2) << 16)
  switch (media_type) {
    case "image/png":
      // The IHDR chunk comes first: width and height at 16 and 20.
      return bytes.length >= 24 ? [be32(16), be32(20)] : undefined
    case "image/gif":
      return bytes.length >= 10 ? [le16(6), le16(8)] : undefined
    case "image/webp": {
      const kind = String.fromCharCode(at(12), at(13), at(14), at(15))
      if (kind === "VP8 " && bytes.length >= 30) return [le16(26) & 0x3fff, le16(28) & 0x3fff]
      if (kind === "VP8L" && bytes.length >= 25) {
        const b = (at(21) | (at(22) << 8) | (at(23) << 16) | (at(24) << 24)) >>> 0
        return [(b & 0x3fff) + 1, ((b >>> 14) & 0x3fff) + 1]
      }
      if (kind === "VP8X" && bytes.length >= 30) return [le24(24) + 1, le24(27) + 1]
      return undefined
    }
    case "image/jpeg": {
      // Markers to the first start of frame (SOF0-SOF15 but DHT, JPG and DAC).
      let i = 2
      while (i + 9 < bytes.length) {
        if (at(i) !== 0xff) return undefined
        const marker = at(i + 1)
        if (marker === 0xff) {
          i++
          continue
        }
        if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
          return [be16(i + 7), be16(i + 5)]
        }
        // Markers without a length.
        if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd9)) {
          i += 2
          continue
        }
        i += 2 + be16(i + 2)
      }
      return undefined
    }
    default:
      return undefined
  }
}

/** The most images a message takes (the server checks it too). */
export const MAX_IMAGES = 10

/**
 * The most a message takes, its text and its images' base64 together:
 * well under the 16 MiB a line to the server can be.
 */
export const MAX_MESSAGE = 12 * 1024 * 1024

/** Why a message of `text` and `images` cannot go, or undefined. */
export function messageTooBig(text: string, images: Image[]): string | undefined {
  if (images.length > MAX_IMAGES) return `${images.length} images: a message takes at most ${MAX_IMAGES}`
  const size = Buffer.byteLength(JSON.stringify(text)) + images.reduce((n, image) => n + image.data.length, 0)
  if (size <= MAX_MESSAGE) return undefined
  return `this message is ${(size / 1024 / 1024).toFixed(1)} MB: a message can be at most 12 MB, images included`
}

/** An image from its bytes, or why it cannot go. */
export function imageOf(bytes: Uint8Array): Image | string {
  const media_type = sniff(bytes)
  if (!media_type) return "that is not a PNG, JPEG, GIF or WebP image"
  if (Math.ceil(bytes.length / 3) * 4 > MAX_IMAGE_BYTES) {
    return `that image is ${(bytes.length / 1024 / 1024).toFixed(1)} MB: images can be at most ${(MAX_IMAGE_BYTES / 4) * 3 / 1024 / 1024} MB`
  }
  const size = dimensions(bytes, media_type)
  if (size && Math.max(...size) > MAX_IMAGE_SIDE) {
    return `that image is ${size[0]}x${size[1]} pixels: images can be at most ${MAX_IMAGE_SIDE} pixels on a side`
  }
  return { media_type, data: Buffer.from(bytes).toString("base64") }
}

/**
 * What a paste is when it is one absolute path to a file (a dropped file
 * arrives as its path, quoted when it has spaces, or as a file:// URL): an
 * image or another file. Plain text, a bare name and a network path are
 * undefined: a pasted word is not a file, and looking up `\\host\share`
 * would make Windows connect to that host with the user's credentials.
 */
export function pastedPath(text: string): { kind: "image" | "file"; path: string } | undefined {
  let t = text.trim()
  if (!t || t.includes("\n")) return undefined
  if ((t.startsWith('"') && t.endsWith('"')) || (t.startsWith("'") && t.endsWith("'"))) t = t.slice(1, -1)
  if (t.startsWith("file://")) {
    try {
      t = decodeURIComponent(t.slice(7)).replace(/^\/([A-Za-z]:)/, "$1")
    } catch {
      return undefined
    }
  }
  if (networkPath(t) || !isAbsolute(t)) return undefined
  // A shell-escaped name, as terminals drop it: macOS and Linux terminals
  // escape spaces and every shell metacharacter (`\(`, `\'`, `\&`). On
  // Windows a backslash is a separator, so only `\ ` is undone there.
  if (!existsSync(t)) t = process.platform === "win32" ? t.replace(/\\ /g, " ") : t.replace(/\\(.)/g, "$1")
  if (networkPath(t)) return undefined
  try {
    if (!statSync(t).isFile()) return undefined
  } catch {
    return undefined
  }
  const dot = t.lastIndexOf(".")
  const ext = dot === -1 ? "" : t.slice(dot).toLowerCase()
  return { kind: IMAGE_TYPES[ext] ? "image" : "file", path: t }
}

/** A UNC, `\\?\` or `\\.\` path, or a file:// URL's host: one that may reach another machine. */
function networkPath(path: string): boolean {
  return /^[\\/]{2}/.test(path)
}

/** The image file at `path`, or why it cannot go. */
export function readImage(path: string): Image | string {
  try {
    return imageOf(readFileSync(path))
  } catch (error) {
    return `could not read ${path}: ${(error as Error).message}`
  }
}

/** `@path` for a file: relative to `cwd` when it is inside, with `/`; quoted when it has spaces. No `cwd`: whole. */
export function mention(path: string, cwd: string | undefined): string {
  const rel = cwd === undefined ? "" : relative(cwd, path)
  const shown = (rel && !rel.startsWith("..") && !isAbsolute(rel) ? rel : path).split(sep).join("/")
  return shown.includes(" ") ? `@"${shown}"` : `@${shown}`
}

/** A clipboard reader (PowerShell, osascript, wl-paste, xclip) still running after this is stopped. */
const CLIPBOARD_TIMEOUT_MS = 5000

/**
 * The image on the clipboard, as PNG bytes, or undefined. It asks the
 * system without showing anything: PowerShell with a hidden window on
 * Windows, `osascript` on macOS, `wl-paste` or `xclip` on Linux.
 */
export async function clipboardImage(): Promise<Uint8Array | undefined> {
  const run = async (cmd: string[]): Promise<string | undefined> => {
    try {
      const child = Bun.spawn(cmd, { stdout: "pipe", stderr: "ignore", stdin: "ignore", windowsHide: true })
      const stuck = setTimeout(() => child.kill(), CLIPBOARD_TIMEOUT_MS)
      try {
        const out = await new Response(child.stdout).text()
        return (await child.exited) === 0 ? out : undefined
      } finally {
        clearTimeout(stuck)
      }
    } catch {
      return undefined
    }
  }
  if (process.platform === "win32") {
    const script =
      "Add-Type -AssemblyName System.Windows.Forms,System.Drawing;" +
      "$i=[System.Windows.Forms.Clipboard]::GetImage();" +
      "if($i){$m=New-Object System.IO.MemoryStream;$i.Save($m,[System.Drawing.Imaging.ImageFormat]::Png);[Convert]::ToBase64String($m.ToArray())}"
    const out = (await run(["powershell", "-NoProfile", "-NonInteractive", "-STA", "-WindowStyle", "Hidden", "-Command", script]))?.trim()
    return out ? Buffer.from(out, "base64") : undefined
  }
  if (process.platform === "darwin") {
    const out = await run(["osascript", "-e", "the clipboard as «class PNGf»"])
    const hex = out && /«data PNGf([0-9A-Fa-f]+)»/.exec(out)?.[1]
    return hex ? Buffer.from(hex, "hex") : undefined
  }
  for (const cmd of [["wl-paste", "--no-newline", "--type", "image/png"], ["xclip", "-selection", "clipboard", "-t", "image/png", "-o"]]) {
    try {
      const child = Bun.spawn(cmd, { stdout: "pipe", stderr: "ignore", stdin: "ignore" })
      const stuck = setTimeout(() => child.kill(), CLIPBOARD_TIMEOUT_MS)
      try {
        const bytes = new Uint8Array(await new Response(child.stdout).arrayBuffer())
        if ((await child.exited) === 0 && bytes.length > 0) return bytes
      } finally {
        clearTimeout(stuck)
      }
    } catch {
      // Not installed: the next one.
    }
  }
  return undefined
}

/**
 * The most clipboard text sent for a plugin's `Clipboard:Read`, in UTF-8
 * bytes: what the server keeps (`MAX_READ`). More would only make the line
 * longer, or past the line limit be refused and the read time out.
 */
export const MAX_CLIPBOARD_READ = 1024 * 1024

/** `text` cut to at most `max` UTF-8 bytes, on a character boundary. */
export function cutUtf8(text: string, max: number): string {
  const bytes = new TextEncoder().encode(text)
  if (bytes.length <= max) return text
  let end = max
  // Back to the first byte of a character.
  while (end > 0 && ((bytes[end] ?? 0) & 0xc0) === 0x80) end--
  return new TextDecoder().decode(bytes.subarray(0, end))
}

/**
 * The text on the system clipboard, for a plugin's `Clipboard:Read`;
 * undefined where there is none or it cannot be read. No window opens.
 */
export async function clipboardText(): Promise<string | undefined> {
  const run = async (cmd: string[]): Promise<string | undefined> => {
    try {
      const child = Bun.spawn(cmd, { stdout: "pipe", stderr: "ignore", stdin: "ignore", windowsHide: true })
      const stuck = setTimeout(() => child.kill(), CLIPBOARD_TIMEOUT_MS)
      try {
        const out = await new Response(child.stdout).text()
        return (await child.exited) === 0 ? out : undefined
      } finally {
        clearTimeout(stuck)
      }
    } catch {
      return undefined
    }
  }
  if (process.platform === "win32") {
    // UTF-8 out, and no newline added after the text.
    const script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8;$t=Get-Clipboard -Raw;if($t){[Console]::Out.Write($t)}"
    return run(["powershell", "-NoProfile", "-NonInteractive", "-STA", "-WindowStyle", "Hidden", "-Command", script])
  }
  if (process.platform === "darwin") return run(["pbpaste"])
  for (const cmd of [["wl-paste", "--no-newline"], ["xclip", "-selection", "clipboard", "-o"]]) {
    const text = await run(cmd)
    if (text !== undefined) return text
  }
  return undefined
}

// ------------------------------------------------------------ @ completion

/** Folders `@` does not look in. */
const SKIP = new Set([".git", "node_modules", "target", "dist", "build", ".venv", "__pycache__", ".next"])
/** Files `@` looks at, at most, in a folder. */
const MAX_FILES = 5000

const indexes = new Map<string, { at: number; files: string[] }>()

/** The files under `cwd` (relative, with `/`), looked up again after 10 seconds. */
export function filesIn(cwd: string, now = Date.now()): string[] {
  const known = indexes.get(cwd)
  if (known && now - known.at < 10_000) return known.files
  const files: string[] = []
  const walk = (dir: string, rel: string, depth: number) => {
    if (files.length >= MAX_FILES || depth > 12) return
    let entries: import("node:fs").Dirent[]
    try {
      entries = readdirSync(dir, { withFileTypes: true })
    } catch {
      return
    }
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const entry of entries) {
      if (files.length >= MAX_FILES) return
      const path = rel ? `${rel}/${entry.name}` : entry.name
      if (entry.isDirectory()) {
        if (!SKIP.has(entry.name) && !entry.name.startsWith(".")) walk(join(dir, entry.name), path, depth + 1)
      } else if (entry.isFile()) files.push(path)
    }
  }
  walk(cwd, "", 0)
  indexes.set(cwd, { at: now, files })
  return files
}

/**
 * Files matching `query` in order (the letters of `query` appear in the
 * path in order), best first: a match in the file's name, letters
 * together, shorter paths.
 */
export function fuzzy(query: string, files: string[], limit = 50): string[] {
  const q = query.toLowerCase()
  if (!q) return files.slice(0, limit)
  const scored: { file: string; score: number }[] = []
  for (const file of files) {
    const lower = file.toLowerCase()
    let at = 0
    let score = 0
    let last = -2
    for (const c of q) {
      const found = lower.indexOf(c, at)
      if (found === -1) {
        score = -1
        break
      }
      score += found === last + 1 ? 3 : 1
      last = found
      at = found + 1
    }
    if (score < 0) continue
    const name = lower.slice(lower.lastIndexOf("/") + 1)
    // The letters together anywhere count as together.
    if (lower.includes(q)) score = Math.max(score, 1 + 3 * (q.length - 1)) + 5
    if (name.includes(q)) score += 20
    if (name.startsWith(q)) score += 10
    // The name itself, before its extension.
    if (name.split(".")[0] === q) score += 15
    scored.push({ file, score: score * 100 - file.length })
  }
  return scored.sort((a, b) => b.score - a.score).slice(0, limit).map((s) => s.file)
}

/** The `@query` the cursor is at the end of, or undefined. */
export function mentionAt(before: string): string | undefined {
  const m = /(?:^|\s)@([^\s"]*)$/.exec(before)
  return m ? m[1] : undefined
}
