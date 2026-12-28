// Tries the Windows installer by using it: installs it silently into a
// folder of its own, runs the app, installs over it while the app and its
// server run, and uninstalls it while they run. Nothing may be left, and an
// h7-server from another folder must live through all of it.
//
// It never opens the installer's window. By hand, before a release: update an
// older H7 with all the defaults, and answer "H7 is running" with Cancel and
// with OK; the same with only the server running, and with it running as
// administrator; uninstall with "Delete the application data" ticked and the
// window open; and install on a Windows without WebView2.

import { createHash } from "node:crypto"
import { appendFileSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import type { Packaged } from "../../scripts/installers"
import { cleaned } from "../../scripts/try_app"
import { type Machine, type State, windowsMachine } from "./machine"

/** What the installer puts into its folder, at least. */
export const FILES = ["h7-desktop.exe", "h7-server.exe", "LICENSE.txt", "THIRD-PARTY.txt", "uninstall.exe"]

const slashes = (path: string) => path.replaceAll("\\", "/").toLowerCase()

/** True when `path` lies in `folder`, as Windows compares them. */
export function inside(path: string, folder: string): boolean {
  return slashes(path).startsWith(`${slashes(folder).replace(/\/$/, "")}/`)
}

const running = (state: State, folder: string) => state.processes.filter((p) => inside(p.path, folder))
const unquoted = (text: string) => text.replace(/^"(.*)"$/, "$1")
const sha256 = (path: string) => createHash("sha256").update(readFileSync(path)).digest("hex")

/** What is there of an H7 installed in `folder`, in words. */
export function leftOf(state: State, folder: string): string[] {
  return [
    ...(existsSync(folder) ? [`the folder ${folder}`] : []),
    ...(state.entry ? ["its line in the list of installed apps"] : []),
    ...(state.remembered ? ["its settings in the registry"] : []),
    ...state.links.map((link) => `the shortcut ${link.path}`),
    ...(state.data ? [`its data in ${state.data}`] : []),
    ...running(state, folder).map((p) => `the running program ${p.path} (${p.pid})`),
    ...(state.browsers > 0 ? [`${state.browsers} running programs of WebView2`] : []),
  ]
}

/** What is wrong with H7 `version` installed in `folder`, in words. */
export function wrongWith(state: State, folder: string, version: string): string[] {
  const { entry, links } = state
  const wrong = FILES.filter((name) => !existsSync(join(folder, name))).map((name) => `${name} is not in ${folder}`)
  if (!entry) wrong.push("it is not in the list of installed apps")
  else {
    // "H7" is the terminal H7's name for winget (hooks.nsh).
    if (entry.name !== "H7 Desktop") wrong.push(`the list of installed apps calls it ${entry.name}, not H7 Desktop`)
    if (entry.version !== version) wrong.push(`the list of installed apps says version ${entry.version}, not ${version}`)
    if (slashes(unquoted(entry.folder)) !== slashes(folder)) wrong.push(`the list of installed apps says it is in ${entry.folder}`)
    if (slashes(unquoted(entry.uninstall)) !== slashes(join(folder, "uninstall.exe"))) wrong.push(`the list of installed apps uninstalls with ${entry.uninstall}`)
  }
  if (links.length !== 2) wrong.push(`there are ${links.length} shortcuts, not one in the Start menu and one on the desktop`)
  for (const { path, target } of links) {
    if (slashes(target) !== slashes(join(folder, "h7-desktop.exe"))) wrong.push(`the shortcut ${path} opens ${target}`)
  }
  return wrong
}

/** Asks `find` again and again until it finds nothing wrong; throws what it found last. */
async function settled(machine: Machine, what: string, find: (state: State) => string[]): Promise<void> {
  const deadline = Date.now() + machine.patience
  for (;;) {
    const found = find(machine.state())
    if (found.length === 0) return
    if (Date.now() > deadline) throw new Error(`${what}: ${found.join("; ")}`)
    await Bun.sleep(Math.min(500, machine.patience / 10))
  }
}

export async function check(packaged: Packaged, say: (line: string) => void, machine: Machine = windowsMachine()): Promise<void> {
  for (const { path } of packaged.installers) await checkSetup(path, packaged.version, say, machine)
}

async function checkSetup(setup: string, version: string, say: (line: string) => void, machine: Machine): Promise<void> {
  // Windows reads it from the program itself before it starts.
  const program = readFileSync(setup).toString("latin1")
  if (!program.includes('level="asInvoker"')) throw new Error(`${setup} may ask for an administrator`)

  const before = machine.state()
  if (before.entry || before.links.length > 0) throw new Error("H7 is installed here already: uninstall it first, this check would remove it")

  // The whole name: %TEMP% can hold a short one (RUNNER~1). The space is
  // there because many user names have one.
  const temp = mkdtempSync(join(realpathSync.native(tmpdir()), "h7-setup-"))
  const folder = join(temp, "H7 app")
  const app = join(folder, "h7-desktop.exe")
  const server = join(folder, "h7-server.exe")
  const install = () => {
    // /D comes last and takes the rest of the line, without quotes.
    const { code, said } = machine.run(setup, `/S /D=${folder}`)
    if (code !== 0) throw new Error(`${setup} /S ended with ${code}: ${said}`)
  }
  const good = (what: string) => {
    const wrong = wrongWith(machine.state(), folder, version)
    if (wrong.length > 0) throw new Error(`${what}: ${wrong.join("; ")}`)
  }
  let passed = false
  await cleaned(async (later) => {
    later(() => {
      // What went wrong matters more than a folder that cannot go yet.
      try {
        rmSync(temp, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 })
      } catch (error) {
        say(`${temp} stays: ${(error as Error).message}`)
      }
    })
    // Else H7 stays installed, and the next check refuses to start.
    later(async () => {
      const uninstall = join(folder, "uninstall.exe")
      if (passed || !existsSync(uninstall)) return
      machine.run(uninstall, "/S /DELETEAPPDATA")
      await settled(machine, "there is still", (s) => leftOf(s, folder))
    })

    install()
    good("after installing")
    say(`installed into ${folder}`)

    // Another H7's server: only its folder tells it from the app's.
    const other = join(temp, "other")
    mkdirSync(other)
    copyFileSync(server, join(other, "h7-server.exe"))
    const others = await machine.startServer(join(other, "h7-server.exe"), join(temp, "other-home"))
    later(() => others.stop())
    const otherLives = async (what: string) => {
      if (!(await others.answers())) throw new Error(`${what} stopped the h7-server of another folder`)
    }

    // Marks both programs, so it shows whether they are replaced: a silent
    // installer passes over a file it cannot write and still ends with 0.
    const fresh = [app, server].map((path) => ({ path, hash: sha256(path) }))
    for (const { path } of fresh) appendFileSync(path, "an older one")

    const line = await machine.tryApp(app, version, (home, env) => cleaned(async (later) => {
      await settled(machine, "the app's own server", (s) => (running(s, folder).some((p) => slashes(p.path) === slashes(server)) ? [] : [`${server} does not run`]))
      const opened = machine.openApp(app, env)
      // Before the server is stopped: the app would start it again.
      later(() => opened.stop())
      await settled(machine, "the app opened for good", (s) => (running(s, folder).some((p) => p.window) ? [] : ["it shows no window"]))
      install()
      await settled(machine, "after installing over the running app", (s) => running(s, folder).map((p) => `${p.path} still runs`))
      for (const { path, hash } of fresh) if (sha256(path) !== hash) throw new Error(`installing over the running app did not replace ${path}`)
      good("after installing over the running app")
      await otherLives("installing")
      if (!existsSync(join(home, "config.toml"))) throw new Error("installing touched the H7 home")
    }))
    say(line)
    say("installed over the running app and its server")

    await machine.tryApp(app, version, (home, env) => cleaned(async (later) => {
      // As a person does it: with the window open. Its browser ends a little
      // after it, and holds the app's data until then.
      const opened = machine.openApp(app, env)
      // Before the server is stopped: the app would start it again.
      later(() => opened.stop())
      await settled(machine, "the app opened for good", (s) => (running(s, folder).some((p) => p.window) ? [] : ["it shows no window"]))
      if (!running(machine.state(), folder).some((p) => slashes(p.path) === slashes(server))) throw new Error(`${server} does not run: nothing to uninstall over`)
      const { code, said } = machine.run(join(folder, "uninstall.exe"), "/S /DELETEAPPDATA")
      if (code !== 0) throw new Error(`uninstall.exe /S ended with ${code}: ${said}`)
      // It goes on in a copy of itself, after this one ended.
      await settled(machine, "after uninstalling there is still", (s) => leftOf(s, folder))
      await otherLives("uninstalling")
      if (!existsSync(join(home, "config.toml"))) throw new Error("uninstalling deleted the H7 home")
    }))
    say("uninstalled while the app and its server ran; nothing is left")
    passed = true
  })
}
