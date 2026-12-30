// What the checks of more than one system need.

import { spawnSync } from "node:child_process"
import { readdirSync } from "node:fs"
import { join } from "node:path"

import { answers } from "../scripts/try_app"
import { isServer } from "../scripts/version"

/** Throws with all of `problems`, unless there are none. */
export function must(problems: string[], what: string): void {
  if (problems.length > 0) throw new Error(`${what}:\n${problems.map((problem) => `- ${problem}`).join("\n")}`)
}

/** What a command printed; throws with it when the command failed. With
 * `mayFail` that is no error, and what it said on stderr comes too: codesign
 * and spctl answer there. */
export function output(command: string, args: string[], { cwd, mayFail = false }: { cwd?: string; mayFail?: boolean } = {}): string {
  const done = spawnSync(command, args, { encoding: "utf8", cwd, timeout: 120_000, maxBuffer: 1 << 28 })
  if (done.error) throw new Error(`cannot run ${command}: ${done.error.message}`)
  const said = `${done.stdout}${done.stderr}`.trim()
  if (mayFail) return said
  if (done.status !== 0) throw new Error(`${command} ${args.join(" ")} failed (${done.status ?? done.signal}):\n${said}`)
  return done.stdout.trim()
}

/** `output`, or what a test puts in its place. */
export type Run = typeof output

/** The files under `folder`, links as they are, by their paths from there, sorted. */
export function filesIn(folder: string): string[] {
  const walk = (at: string): string[] =>
    readdirSync(join(folder, at), { withFileTypes: true }).flatMap((entry) => {
      const path = at === "" ? entry.name : `${at}/${entry.name}`
      return entry.isDirectory() ? walk(path) : [path]
    })
  return walk("").sort()
}

/** Throws unless the h7-server at `path` is of `version`, and no testkit build. */
export function checkServer(path: string, version: string, run: Run = output): void {
  const says = run(path, ["--version"])
  if (!isServer(says, version)) throw new Error(`${path} --version says "${says}", not "h7-server ${version}"`)
}

/** Throws unless the server of `home` still answers, after what is said in `when`. */
export async function mustAnswer(home: string, when: string, ask = answers): Promise<void> {
  if (!(await ask(home))) throw new Error(`the server does not answer any more after ${when}`)
}
