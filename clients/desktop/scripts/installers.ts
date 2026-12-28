// What the installers are called and where they lie: shared by package.ts,
// which makes them, check.ts and packaging/<system>/check.ts, which try them.

import { createHash } from "node:crypto"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"

/** clients/desktop, and the repository's root. */
export const DESKTOP = join(import.meta.dir, "..")
export const ROOT = join(DESKTOP, "..", "..")

export type System = "windows" | "macos" | "linux"
/** What tauri calls a kind of installer (`--bundles`). */
export type Kind = "nsis" | "dmg" | "deb" | "appimage"

/** The systems h7-server is released for (.github/workflows/build.yml). */
export const TARGETS = {
  "x86_64-pc-windows-msvc": "windows",
  "aarch64-pc-windows-msvc": "windows",
  "x86_64-apple-darwin": "macos",
  "aarch64-apple-darwin": "macos",
  "x86_64-unknown-linux-gnu": "linux",
  "aarch64-unknown-linux-gnu": "linux",
} as const satisfies Record<string, System>
export type Target = keyof typeof TARGETS

/** No AppImage yet, not even when asked for: its environment reaches claude,
 * where it lets a project's own libraries run as code. It comes back with
 * `leave_appimage` in src-tauri/src/start.rs. */
export const KINDS: Record<System, readonly Kind[]> = { windows: ["nsis"], macos: ["dmg"], linux: ["deb"] }

/** How a kind's file ends: tauri's and ours. */
export const ENDS: Record<Kind, string> = { nsis: "-setup.exe", dmg: ".dmg", deb: ".deb", appimage: ".AppImage" }

/** The newest glibc the Linux files may need: Ubuntu 22.04's, the oldest with WebKitGTK 4.1. */
export const GLIBC_FLOOR = "2.35"

export interface Installer {
  kind: Kind
  /** A whole path. */
  path: string
  /** In bytes. */
  size: number
  /** 64 hex characters. */
  sha256: string
}

/** What one run of package.ts made. */
export interface Packaged {
  version: string
  target: Target
  /** The folder all of it lies in, with SHA256SUMS. */
  folder: string
  installers: Installer[]
}

export function isTarget(text: string): text is Target {
  return Object.hasOwn(TARGETS, text)
}

/** This machine's target. */
export function hostTarget(platform: string = process.platform, arch: string = process.arch): Target {
  const cpu = { x64: "x86_64", arm64: "aarch64" }[arch]
  const system = { win32: "pc-windows-msvc", darwin: "apple-darwin", linux: "unknown-linux-gnu" }[platform]
  const target = `${cpu}-${system}`
  if (!isTarget(target)) throw new Error(`there is no H7 for ${platform} ${arch}`)
  return target
}

/** What `--target` names; this machine's own when it is not given. */
export function targetNamed(text: string | undefined, host: Target): Target {
  const target = text ?? host
  if (!isTarget(target)) throw new Error(`no such target: ${target} (they are ${Object.keys(TARGETS).join(", ")})`)
  return target
}

/** What `--bundles` names, in the order of KINDS; all the system has when it is not given. */
export function kindsNamed(text: string | undefined, target: Target): readonly Kind[] {
  const all = KINDS[TARGETS[target]]
  if (text === undefined) return all
  const asked = text.split(",").map((kind) => kind.trim())
  const unknown = asked.filter((kind) => !(all as readonly string[]).includes(kind))
  if (unknown.length) throw new Error(`--bundles for ${target} takes ${all.join(", ")}, not "${unknown.join(", ")}"`)
  return all.filter((kind) => asked.includes(kind))
}

/** Named like the releases' archives: h7-desktop-0.5.0-aarch64-apple-darwin.dmg. */
export function installerName(version: string, target: Target, kind: Kind): string {
  return `h7-desktop-${version}-${target}${ENDS[kind]}`
}

/** The file at `path` as an installer. */
export function installer(kind: Kind, path: string): Installer {
  const bytes = readFileSync(path)
  return { kind, path, size: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex") }
}

/** What lies in `folder` for `target`, of the kinds asked for; one that is missing is an error. */
export function packagedIn(folder: string, version: string, target: Target, kinds: readonly Kind[] = KINDS[TARGETS[target]]): Packaged {
  const installers = kinds.map((kind) => {
    const path = join(folder, installerName(version, target, kind))
    if (!existsSync(path)) throw new Error(`${path} is missing: npm run package makes it`)
    return installer(kind, path)
  })
  return { version, target, folder, installers }
}
