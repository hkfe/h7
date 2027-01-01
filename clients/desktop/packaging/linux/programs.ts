// What programs and libraries need of the system they run on, as binutils'
// `readelf` tells it, and which systems have that.

import { spawnSync } from "node:child_process"
import { closeSync, openSync, readSync } from "node:fs"

import { GLIBC_FLOOR, type Target } from "../../scripts/installers"
import { compareVersions } from "../../scripts/version"

export interface Elf {
  path: string
  /** `Advanced Micro Devices X86-64`, `AArch64`. */
  machine: string
  /** The loader that starts it; none in a library. */
  interpreter?: string
  /** The libraries it names. */
  needs: string[]
  /** Folders it looks for them in, besides the system's. */
  runpath: string[]
  /** The newest glibc it needs: "2.35". */
  glibc?: string
}

const MACHINES = { x86_64: "Advanced Micro Devices X86-64", aarch64: "AArch64" }
const LOADERS = { x86_64: "/lib64/ld-linux-x86-64.so.2", aarch64: "/lib/ld-linux-aarch64.so.1" }
const cpu = (target: Target) => (target.startsWith("aarch64-") ? "aarch64" : "x86_64")

export function isElf(path: string): boolean {
  const head = Buffer.alloc(4)
  const file = openSync(path, "r")
  try {
    return readSync(file, head) === 4 && head.toString("latin1") === "\x7fELF"
  } finally {
    closeSync(file)
  }
}

/** Reads what `readelf -W -h -l -d -V` printed of one file. */
export function parseElf(path: string, said: string): Elf {
  const machine = /^\s*Machine:\s*(.+?)\s*$/m.exec(said)?.[1]
  if (!machine) throw new Error(`${path}: readelf does not say for which processor it is`)
  const all = (pattern: RegExp) => [...said.matchAll(pattern)].map((found) => found[1]!)
  // Only what it needs: glibc's own libraries define such names as well.
  const wanted = said.split(/^Version needs section/m)[1]?.split(/^Version (?:symbols|definition) section/m)[0] ?? ""
  const glibc = [...wanted.matchAll(/Name: GLIBC_(\d[\d.]*)/g)].map((found) => found[1]!)
  return {
    path,
    machine,
    interpreter: /Requesting program interpreter: ([^\]]+)\]/.exec(said)?.[1],
    needs: all(/\(NEEDED\)\s+Shared library: \[([^\]]+)\]/g),
    runpath: all(/\((?:RUNPATH|RPATH)\)\s+Library r(?:un)?path: \[([^\]]*)\]/g).flatMap((list) => list.split(":")),
    glibc: glibc.sort(compareVersions).at(-1),
  }
}

export function readElf(path: string): Elf {
  const done = spawnSync("readelf", ["-W", "-h", "-l", "-d", "-V", path], { encoding: "utf8", maxBuffer: 1 << 28, env: { ...process.env, LC_ALL: "C" } })
  if (done.error) throw new Error(`cannot run readelf (install binutils): ${done.error.message}`)
  if (done.status !== 0) throw new Error(`readelf ${path} failed: ${done.stderr.trim()}`)
  return parseElf(path, done.stdout)
}

/** Why `elf`, built for `target`, would not run on the systems it is meant for. */
export function elfProblems(elf: Elf, target: Target): string[] {
  const problems: string[] = []
  const wants = MACHINES[cpu(target)]
  if (elf.machine !== wants) problems.push(`${elf.path} is for ${elf.machine}, not ${wants}`)
  // NixOS names its own copies: such a program starts on that machine only.
  if (elf.interpreter && elf.interpreter !== LOADERS[cpu(target)]) {
    problems.push(`${elf.path} is started by ${elf.interpreter}, which other machines do not have: build it on Ubuntu 22.04`)
  }
  for (const folder of elf.runpath) {
    if (folder.startsWith("/")) problems.push(`${elf.path} looks for libraries in ${folder}, a folder of the machine that built it`)
  }
  if (elf.glibc && compareVersions(elf.glibc, GLIBC_FLOOR) > 0) problems.push(`${elf.path} needs glibc ${elf.glibc}, newer than ${GLIBC_FLOOR}`)
  return problems
}
