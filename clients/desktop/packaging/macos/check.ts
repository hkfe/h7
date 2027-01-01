// Tries the macOS installer: what is in the .dmg, then the app, copied out of
// it as a person does and run on a home of its own. Nothing goes to
// /Applications. inspect.ts knows what a right app looks like.

import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readlinkSync, realpathSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { hostTarget, type Packaged, type Target } from "../../scripts/installers"
import { answers } from "../../scripts/server"
import { tryApp } from "../../scripts/try_app"
import { checkServer, must, mustAnswer, output, type Run } from "../shared"
import { APP, appProblems, cpuOf, SERVER, signature } from "./inspect"

/** What the check does on this Mac and reads from it. A test puts another one
 * in its place, so the check itself runs without a .dmg. */
export interface Machine {
  host: Target
  run: Run
  tryApp: typeof tryApp
  answers: typeof answers
}

const thisMachine = (): Machine => ({ host: hostTarget(), run: output, tryApp, answers })

/** True when the command ended well. */
function works(run: Run, command: string, args: string[]): boolean {
  try {
    run(command, args)
    return true
  } catch {
    return false
  }
}

/** Opens the .dmg where Finder does not show it, for as long as `use` takes. */
async function withImage(dmg: string, at: string, run: Run, use: () => Promise<void>): Promise<void> {
  mkdirSync(at)
  run("hdiutil", ["attach", dmg, "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", at])
  try {
    await use()
  } finally {
    // Spotlight may hold it for a moment.
    const closed = [[], [], ["-force"]].some((force, i) => {
      if (i > 0) Bun.sleepSync(1000)
      return works(run, "hdiutil", ["detach", at, ...force])
    })
    if (!closed) console.error(`${at} is still mounted: hdiutil detach -force ${at}`)
  }
}

/** What is wrong with the opened image: a person sees the app and the folder to drag it to. */
export function imageProblems(at: string): string[] {
  const seen = readdirSync(at).filter((name) => !name.startsWith(".")).sort()
  if (seen.join() !== "Applications,H7.app") return [`the image shows ${seen.join(", ") || "nothing"}, not H7.app and Applications`]
  const link = join(at, "Applications")
  if (!lstatSync(link).isSymbolicLink() || readlinkSync(link) !== "/Applications") return ["Applications in the image does not lead to /Applications"]
  return []
}

/** True when this Mac can run programs of `target`: an Intel one needs Rosetta on Apple silicon. */
export function runsHere(target: Target, run: Run = output): boolean {
  return works(run, "arch", [`-${cpuOf(target)}`, "/usr/bin/true"])
}

/** The pids of the processes whose program is the file at `path`. */
export function processesOf(path: string, run: Run = output): number[] {
  return run("ps", ["-axww", "-o", "pid=,comm="])
    .split("\n")
    .map((line) => /^\s*(\d+) (.*)$/.exec(line))
    .filter((found) => found?.[2] === path)
    .map((found) => Number(found![1]))
}

export async function check({ version, target, installers }: Packaged, say: (line: string) => void, machine: Machine = thisMachine()): Promise<void> {
  const { run } = machine
  const dmg = installers.find(({ kind }) => kind === "dmg")
  if (!dmg) throw new Error("there is no .dmg to try")
  run("hdiutil", ["verify", dmg.path])
  // Whole: ps shows a program by the path it was started with.
  const temp = realpathSync(mkdtempSync(join(tmpdir(), "h7-macos-")))
  const image = join(temp, "image")
  // A folder with a space, as many a person's has.
  const app = join(temp, "My Apps", "H7.app")
  // ditto copies as Finder does, with everything a file has.
  const copy = () => run("ditto", [join(image, "H7.app"), app])
  try {
    await withImage(dmg.path, image, run, async () => {
      must(imageProblems(image), dmg.path)
      copy()
      must(appProblems(app, version, target, run), "H7.app")
      say(`${dmg.path}: H7.app ${version} for ${cpuOf(target)}, and Applications to drag it to`)

      const by = signature(run("codesign", ["-dvv", app], { mayFail: true }))
      // A seal that does not hold is worse than none.
      if (by !== "none") run("codesign", ["--verify", "--deep", "--strict", app])
      say(`signed by: ${by}; Gatekeeper says: ${run("spctl", ["--assess", "--type", "execute", "-vv", app], { mayFail: true }).replaceAll(app, "H7.app").replaceAll("\n", ", ")}`)

      if (!runsHere(target, run)) {
        // Its own programs run on every Mac: then something else is wrong.
        if (target === machine.host) throw new Error(`H7.app was not run: this Mac does not run ${cpuOf(target)} programs, its own`)
        // An annotation in CI: the job stays green, as the runner lacks it, not the app.
        say(`${process.env.GITHUB_ACTIONS === "true" ? "::warning::" : ""}NOT RUN: this Mac cannot run ${cpuOf(target)} programs`)
        return
      }
      const server = join(app, SERVER)
      checkServer(server, version, run)

      const smoke = await machine.tryApp(join(app, APP), {
        version,
        meanwhile: async (home) => {
          const running = processesOf(server, run)
          if (running.length !== 1) throw new Error(`${running.length} servers run from ${server}, not one`)
          // An update: a new app is dragged over the old one, whose server still runs.
          rmSync(app, { recursive: true })
          copy()
          await mustAnswer(home, "the app was replaced", machine.answers)
          if (processesOf(server, run).join() !== running.join()) throw new Error("the server did not live through the app being replaced")
          say("the window closed and the app replaced: its server still answers")
        },
      })
      say(`it runs, with the server beside it: ${smoke}`)
      if (processesOf(server, run).length > 0) throw new Error(`${server} still runs after it was stopped`)
    })
  } finally {
    // Never through a mounted image, which cannot be deleted.
    if (!existsSync(join(image, "H7.app"))) rmSync(temp, { recursive: true, force: true })
  }
}
