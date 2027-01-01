// Reads a .deb without dpkg, which not every Linux has: an `ar` archive of
// two tar files, one with the package's own words, one with its files.

import { spawnSync } from "node:child_process"
import { chmodSync, mkdirSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"

export interface Entry {
  /** From the root of the archive, without `./` or a slash at either end. */
  path: string
  type: "file" | "folder" | "other"
  /** The permissions, setuid and its like included. */
  mode: number
  uid: number
  gid: number
  data: Uint8Array
}

export interface Deb {
  /** The fields of `control`, a long description with its line breaks. */
  control: Record<string, string>
  /** What dpkg reads or runs besides `control`: `md5sums`, `postinst`. */
  others: string[]
  files: Entry[]
}

const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes)

/** The members of an `ar` archive, by name. */
export function readAr(bytes: Uint8Array): Map<string, Uint8Array> {
  if (text(bytes.subarray(0, 8)) !== "!<arch>\n") throw new Error("not an ar archive")
  const members = new Map<string, Uint8Array>()
  for (let at = 8; at < bytes.length; ) {
    const head = text(bytes.subarray(at, at + 60))
    const size = Number(head.slice(48, 58))
    if (!head.endsWith("`\n") || !Number.isInteger(size) || at + 60 + size > bytes.length) throw new Error(`the ar archive is broken at byte ${at}`)
    members.set(head.slice(0, 16).trim().replace(/\/$/, ""), bytes.subarray(at + 60, at + 60 + size))
    // Each starts at an even byte.
    at += 60 + size + (size % 2)
  }
  return members
}

/** An `ar` archive of `members`, as readAr gives them. */
export function writeAr(members: ReadonlyMap<string, Uint8Array>): Uint8Array {
  const parts = [...members].map(([name, data]) => {
    const head = `${name.padEnd(16)}${"0".padEnd(12)}${"0".padEnd(6)}${"0".padEnd(6)}${"100644".padEnd(8)}${String(data.length).padEnd(10)}\`\n`
    return Buffer.concat([Buffer.from(head), data, Buffer.alloc(data.length % 2, "\n")])
  })
  return Buffer.concat([Buffer.from("!<arch>\n"), ...parts])
}

/** The entries of a tar file, as tauri writes them: GNU's form. */
export function readTar(bytes: Uint8Array): Entry[] {
  const entries: Entry[] = []
  let long: string | undefined
  for (let at = 0; at + 512 <= bytes.length; ) {
    const head = bytes.subarray(at, at + 512)
    if (head.every((byte) => byte === 0)) break
    const field = (from: number, to: number) => text(head.subarray(from, to)).split("\0", 1)[0]!
    const octal = (from: number, to: number) => Number.parseInt(field(from, to).trim() || "0", 8)
    const size = octal(124, 136)
    const data = bytes.subarray(at + 512, at + 512 + size)
    if (Number.isNaN(size) || data.length < size) throw new Error(`the tar file is broken at byte ${at}`)
    at += 512 + Math.ceil(size / 512) * 512
    const kind = field(156, 157)
    // A name of over 100 bytes comes first, as an entry of its own.
    if (kind === "L") {
      long = text(data).split("\0", 1)[0]!
      continue
    }
    const path = (long ?? field(0, 100)).replace(/^\.\//, "").replace(/\/$/, "")
    long = undefined
    const type = kind === "0" || kind === "" ? "file" : kind === "5" ? "folder" : "other"
    if (path !== "" && path !== ".") entries.push({ path, type, mode: octal(100, 108), uid: octal(108, 116), gid: octal(116, 124), data })
  }
  return entries
}

/** The fields of a control file: a line that starts with a space goes on with the one before. */
export function readControl(control: string): Record<string, string> {
  const fields: Record<string, string> = {}
  let last = ""
  for (const line of control.split("\n")) {
    if (line.trim() === "") continue
    const field = /^([^\s:]+):\s*(.*)$/.exec(line)
    if (field) fields[(last = field[1]!)] = field[2]!
    else if (/^\s/.test(line) && last !== "") fields[last] += `\n${line.trim()}`
    else throw new Error(`not a line of a control file: ${line}`)
  }
  return fields
}

/** Node reads no xz; every system that builds a .deb has the program. */
function unxz(bytes: Uint8Array): Uint8Array {
  const done = spawnSync("xz", ["-dc"], { input: bytes, maxBuffer: 1 << 30 })
  if (done.status !== 0) throw new Error(`cannot unpack with xz: ${done.error?.message ?? done.stderr}`)
  return done.stdout
}

function unpacked(members: Map<string, Uint8Array>, name: string): Uint8Array {
  for (const [end, open] of [[".gz", Bun.gunzipSync], [".xz", unxz], [".zst", Bun.zstdDecompressSync], ["", (b: Uint8Array) => b]] as const) {
    const bytes = members.get(name + end)
    if (bytes) return open(bytes as Uint8Array<ArrayBuffer>)
  }
  throw new Error(`the .deb has no ${name}`)
}

export function readDeb(bytes: Uint8Array): Deb {
  const members = readAr(bytes)
  const format = members.get("debian-binary")
  if (!format || !text(format).startsWith("2.")) throw new Error("not a .deb of format 2")
  const own = readTar(unpacked(members, "control.tar")).filter(({ type }) => type !== "folder")
  const control = own.find(({ path }) => path === "control")
  if (!control) throw new Error("the .deb has no control file")
  return {
    control: readControl(text(control.data)),
    others: own.map(({ path }) => path).filter((path) => path !== "control"),
    files: readTar(unpacked(members, "data.tar")),
  }
}

/** H7's version as dpkg sorts it right: 0.6.0~rc.1 comes before 0.6.0, and
 * 0.6.0-rc.1 would come after it (.github/scripts/packages.py, deb_version). */
export const debVersion = (version: string) => version.replace("-", "~")

/** One tar entry with other contents. */
function rewritten(head: Uint8Array, data: Uint8Array): Uint8Array {
  const next = Buffer.from(head)
  next.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124, "latin1")
  // The sum counts its own field as spaces.
  next.fill(" ", 148, 156)
  const sum = next.reduce((all, byte) => all + byte, 0)
  next.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148, "latin1")
  return Buffer.concat([next, data, Buffer.alloc((512 - (data.length % 512)) % 512)])
}

/** The .deb with `version` as debVersion has it: tauri writes H7's own, and takes no other. */
export function withDebVersion(bytes: Uint8Array, version: string): Uint8Array {
  const members = readAr(bytes)
  const tar = unpacked(members, "control.tar")
  const parts: Uint8Array[] = []
  let done = false
  for (let at = 0; at < tar.length; ) {
    const head = tar.subarray(at, at + 512)
    const size = Number.parseInt(text(head.subarray(124, 136)).split("\0", 1)[0]!.trim() || "0", 8)
    const end = at + 512 + Math.ceil(size / 512) * 512
    const name = text(head.subarray(0, 100)).split("\0", 1)[0]!.replace(/^\.\//, "")
    if (name === "control") {
      const control = text(tar.subarray(at + 512, at + 512 + size))
      const line = `Version: ${version}`
      if (!control.split("\n").includes(line)) throw new Error(`the .deb's control file does not say ${line}`)
      parts.push(rewritten(head, Buffer.from(control.split("\n").map((one) => (one === line ? `Version: ${debVersion(version)}` : one)).join("\n"))))
      done = true
    } else parts.push(tar.subarray(at, end))
    at = end
  }
  if (!done) throw new Error("the .deb has no control file")
  // dpkg reads each member by its own ending.
  const next = [...members].map(([name, data]): [string, Uint8Array] => (name.startsWith("control.tar") ? ["control.tar.gz", Bun.gzipSync(Buffer.concat(parts))] : [name, data]))
  return writeAr(new Map(next))
}

/** Writes the files under `folder`, as this user's own. */
export function unpack(files: Entry[], folder: string): void {
  for (const { path, type, mode, data } of files) {
    if (path.startsWith("/") || path.split("/").includes("..")) throw new Error(`${path} leads out of the package`)
    const at = join(folder, path)
    if (type === "folder") mkdirSync(at, { recursive: true })
    if (type !== "file") continue
    mkdirSync(dirname(at), { recursive: true })
    writeFileSync(at, data)
    chmodSync(at, mode & 0o777)
  }
}
