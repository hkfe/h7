// Makes a small .deb as tauri does, for the tests.

import { writeAr } from "./deb"

/** What an entry has besides its path; root owns it by default. */
interface Made {
  data?: string
  mode?: number
  /** tar's letter for what it is: "0" a file, "2" a link, "3" a device, "5" a folder. */
  kind?: string
  uid?: number
  gid?: number
}

/** One entry of a tar file; a path that ends in `/` is a folder. */
export function tarred(path: string, made: Made = {}): Buffer {
  const folder = path.endsWith("/")
  const { data = "", mode = folder ? 0o755 : 0o644, kind = folder ? "5" : "0", uid = 0, gid = 0 } = made
  const head = Buffer.alloc(512)
  const octal = (value: number, at: number, length: number) => head.write(value.toString(8).padStart(length - 1, "0"), at)
  head.write(path.slice(0, 100), 0)
  octal(mode, 100, 8)
  octal(uid, 108, 8)
  octal(gid, 116, 8)
  octal(data.length, 124, 12)
  head.fill(" ", 148, 156)
  head.write(kind, 156)
  head.write("ustar  ", 257)
  octal(head.reduce((all, byte) => all + byte, 0), 148, 7)
  const body = Buffer.alloc(Math.ceil(data.length / 512) * 512)
  body.write(data, "latin1")
  const long = path.length > 100 ? [tarred("././@LongLink", { data: `${path}\0`, kind: "L" })] : []
  return Buffer.concat([...long, head, body])
}
export const tar = (...entries: Buffer[]) => Buffer.concat([...entries, Buffer.alloc(1024)])
export const ar = (members: Record<string, Uint8Array>) => Buffer.from(writeAr(new Map(Object.entries(members))))

const CONTROL = `Package: h7-desktop
Version: 1.2.3
Architecture: amd64
Maintainer: hkfe
Depends: libc6 (>= 2.35), libwebkit2gtk-4.1-0 (>= 2.40), libgtk-3-0
Description: A window for your Claude Code threads
 It follows them live.
 .
 Claude Code is not part of it.
`
/** The files of H7's .deb, but for more icons. */
export const PATHS = [
  "usr/bin/h7-desktop",
  "usr/lib/h7-desktop/LICENSE.txt",
  "usr/lib/h7-desktop/THIRD-PARTY.txt",
  "usr/lib/h7-desktop/h7-desktop",
  "usr/lib/h7-desktop/h7-server",
  "usr/share/applications/h7-desktop.desktop",
  "usr/share/doc/h7-desktop/copyright",
  "usr/share/icons/hicolor/128x128/apps/h7-desktop.png",
  "usr/share/icons/hicolor/256x256@2/apps/h7-desktop.png",
]
const parents = (path: string) => path.split("/").slice(0, -1).map((_, i, all) => `${all.slice(0, i + 1).join("/")}/`)

export interface DebOptions {
  version?: string
  /** What is in a file; `this is <path>` by default. */
  data?: Record<string, string>
  /** More entries of data.tar. */
  more?: Buffer[]
  /** How both tar files are packed, and how their names end. */
  pack?: [end: string, (bytes: Uint8Array<ArrayBuffer>) => Uint8Array]
}

export function debBytes({ version = "1.2.3", data = {}, more = [], pack: [end, packed] = [".gz", Bun.gzipSync] }: DebOptions = {}): Buffer {
  const folders = [...new Set(PATHS.flatMap(parents))].map((path) => tarred(path))
  const files = PATHS.map((path) => tarred(path, { data: data[path] ?? `this is ${path}`, mode: /\/h7-(desktop|server)$/.test(path) ? 0o755 : 0o644 }))
  return ar({
    "debian-binary": Buffer.from("2.0\n"),
    [`control.tar${end}`]: packed(tar(tarred("control", { data: CONTROL.replace("1.2.3", version) }), tarred("md5sums", { data: "x" }))),
    [`data.tar${end}`]: packed(tar(...folders, ...files, ...more)),
  })
}
