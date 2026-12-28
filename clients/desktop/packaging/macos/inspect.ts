// Reads what an H7.app is made of, with the tools macOS and its command line
// tools have, and says what is wrong with it. check.ts then runs the app.

import { accessSync, constants } from "node:fs"
import { join } from "node:path"

import type { Target } from "../../scripts/installers"
import { compareVersions } from "../../scripts/version"
import { filesIn, output, type Run } from "../shared"

/** The oldest macOS the app runs on. The page's regular expressions look
 * behind (`(?<!`), which WebKit reads since Safari 16.4: before that the
 * whole page is a syntax error, and the window stays empty. */
export const MINIMUM_SYSTEM = "13.3"

/** The programs of the app: h7-server lies beside it, where start.rs looks. */
export const APP = "Contents/MacOS/h7-desktop"
export const SERVER = "Contents/MacOS/h7-server"

const FILES = [
  "Contents/Info.plist",
  APP,
  SERVER,
  "Contents/Resources/LICENSE.txt",
  "Contents/Resources/THIRD-PARTY.txt",
  "Contents/Resources/icon.icns",
]

/** What lipo calls the processor of `target`. */
export function cpuOf(target: Target): "arm64" | "x86_64" {
  return target.startsWith("aarch64-") ? "arm64" : "x86_64"
}

/** The oldest macOS a program says it runs on, in what `vtool -show-build` printed. */
export function minimumSystem(vtool: string): string {
  // Older programs, and Intel ones for an old system, have the second form.
  const found = /^\s*minos (\S+)$/m.exec(vtool) ?? /LC_VERSION_MIN_MACOSX[^]*?^\s*version (\S+)$/m.exec(vtool)
  if (!found) throw new Error(`no minimum system in:\n${vtool}`)
  return found[1]!
}

/** The libraries of `otool -L` that do not come with macOS: a person's Mac has none of them. */
export function foreignLibraries(otool: string): string[] {
  return otool
    .split("\n")
    .filter((line) => /^\s+\S/.test(line))
    .map((line) => line.trim().replace(/ \(compatibility version .*$/, ""))
    .filter((path) => !path.startsWith("/usr/lib/") && !path.startsWith("/System/Library/"))
}

/** How an app is signed, from what `codesign -dvv` printed.
 * - `none`: at most the linker's own mark on each program, nothing for the app as a whole
 * - `ad hoc`: sealed, by nobody
 * - else the name of who signed it */
export function signature(codesign: string): string {
  if (/not signed at all/.test(codesign) || /^Sealed Resources=none$/m.test(codesign)) return "none"
  const by = /^Authority=(.+)$/m.exec(codesign)
  if (by) return by[1]!
  if (/^Signature=adhoc$/m.test(codesign)) return "ad hoc"
  throw new Error(`cannot tell how the app is signed:\n${codesign}`)
}

/** What is wrong with an Info.plist; `words` are ours, from the Info.plist beside this file. */
export function plistProblems(plist: Record<string, unknown>, version: string, words: Record<string, unknown>): string[] {
  const wanted: Record<string, unknown> = {
    CFBundleDisplayName: "H7",
    CFBundleName: "H7",
    CFBundleIdentifier: "lol.adam.h7",
    CFBundlePackageType: "APPL",
    CFBundleExecutable: "h7-desktop",
    CFBundleIconFile: "icon.icns",
    CFBundleShortVersionString: version,
    CFBundleVersion: version,
    LSApplicationCategoryType: "public.app-category.developer-tools",
    LSMinimumSystemVersion: MINIMUM_SYSTEM,
    NSHighResolutionCapable: true,
    ...words,
  }
  return Object.entries(wanted)
    .filter(([key, value]) => plist[key] !== value)
    .map(([key, value]) => `Info.plist: ${key} is ${JSON.stringify(plist[key])}, not ${JSON.stringify(value)}`)
}

/** A .plist file as an object. */
export function readPlist(path: string, run: Run = output): Record<string, unknown> {
  return JSON.parse(run("plutil", ["-convert", "json", "-o", "-", path])) as Record<string, unknown>
}

/** Missing files, and ones nobody meant to ship. A signature adds its own. */
export function fileProblems(files: string[]): string[] {
  const signed = (path: string) => path.startsWith("Contents/_CodeSignature/") || path === "Contents/CodeResources"
  return [
    ...FILES.filter((path) => !files.includes(path)).map((path) => `${path} is missing`),
    ...files.filter((path) => !FILES.includes(path) && !signed(path)).map((path) => `${path} should not be there`),
  ]
}

function programProblems(path: string, name: string, target: Target, run: Run): string[] {
  const problems: string[] = []
  try {
    accessSync(path, constants.X_OK)
  } catch {
    problems.push(`${name} is not executable`)
  }
  const cpus = run("lipo", ["-archs", path])
  if (cpus !== cpuOf(target)) problems.push(`${name} is for ${cpus}, not ${cpuOf(target)}`)
  const oldest = minimumSystem(run("vtool", ["-show-build", path]))
  if (compareVersions(oldest, MINIMUM_SYSTEM) > 0) problems.push(`${name} needs macOS ${oldest}, and the app promises ${MINIMUM_SYSTEM}`)
  for (const library of foreignLibraries(run("otool", ["-L", path]))) problems.push(`${name} needs ${library}, which macOS does not have`)
  return problems
}

/** All that is wrong with the app at `app`, found without running it. */
export function appProblems(app: string, version: string, target: Target, run: Run = output): string[] {
  const problems = fileProblems(filesIn(app))
  // The rest reads those files.
  if (problems.some((problem) => problem.endsWith("is missing"))) return problems
  const words = readPlist(join(import.meta.dir, "Info.plist"), run)
  problems.push(...plistProblems(readPlist(join(app, "Contents/Info.plist"), run), version, words))
  for (const name of [APP, SERVER]) problems.push(...programProblems(join(app, name), name, target, run))
  return problems
}
