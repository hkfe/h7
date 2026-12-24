// Tries the installers `npm run package` made on this system: `npm run
// package:check -- --folder DIR [--target T] [--bundles KIND]`. What each
// system checks is in packaging/<system>/check.ts.

import { existsSync, readFileSync } from "node:fs"
import { basename, join, resolve } from "node:path"
import { parseArgs } from "node:util"

import { check as linux } from "../packaging/linux/check"
import { check as macos } from "../packaging/macos/check"
import { check as windows } from "../packaging/windows/check"
import { hostTarget, type Kind, kindsNamed, type Packaged, packagedIn, ROOT, type System, type Target, targetNamed, TARGETS } from "./installers"
import { workspaceVersion } from "./version"

/** Unpacks or installs what is in `packaged`, runs it and cleans up; throws with the first thing that is wrong. */
export type Check = (packaged: Packaged, say: (line: string) => void) => Promise<void>

export const CHECKS: Record<System, Check> = { linux, macos, windows }

export interface CheckOptions {
  target: Target
  folder: string
  kinds: readonly Kind[]
}

/** What the command line asks for; throws when it cannot be done on `host`. */
export function checkOptions(args: string[], host: Target, env: Record<string, string | undefined>): CheckOptions {
  const { values } = parseArgs({
    args,
    options: { target: { type: "string" }, folder: { type: "string" }, bundles: { type: "string" }, install: { type: "boolean" } },
  })
  const target = targetNamed(values.target, host)
  const system = TARGETS[target]
  if (system !== TARGETS[host]) throw new Error(`${target} cannot be tried on this system`)
  if (!values.folder) throw new Error("--folder names the folder npm run package wrote")
  // The others are only unpacked. This one changes the user's own registry,
  // shortcuts and app data, which nobody expects of a check.
  if (system === "windows" && env.GITHUB_ACTIONS !== "true" && !values.install) {
    throw new Error("this installs H7 for you, removes it again and deletes the desktop app's own data: add --install if that is all right")
  }
  return { target, folder: resolve(values.folder), kinds: kindsNamed(values.bundles, target) }
}

/** Throws unless SHA256SUMS lists each installer, as it is. */
export function checkSums({ folder, installers }: Packaged): void {
  const path = join(folder, "SHA256SUMS")
  if (!existsSync(path)) throw new Error(`${path} is missing: npm run package makes it`)
  const lines = readFileSync(path, "utf8").split("\n")
  for (const { path: file, sha256 } of installers) {
    if (!lines.includes(`${sha256}  ${basename(file)}`)) throw new Error(`SHA256SUMS does not have ${basename(file)} as it is (${sha256})`)
  }
}

if (import.meta.main) {
  const say = (line: string) => console.log(line)
  try {
    const { target, folder, kinds } = checkOptions(process.argv.slice(2), hostTarget(), process.env)
    const version = workspaceVersion(readFileSync(join(ROOT, "Cargo.toml"), "utf8"))
    const packaged = packagedIn(folder, version, target, kinds)
    checkSums(packaged)
    await CHECKS[TARGETS[target]](packaged, say)
    say(`${target}: ${kinds.join(" and ")} passed`)
  } catch (error) {
    // What is wrong with the installer, not where in this file it was found.
    console.error(`error: ${(error as Error).message}`)
    process.exit(1)
  }
}
