import { afterEach, expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { check, FILES, inside } from "../packaging/windows/check"
import { type Machine, names, readRun, readState, type State, windowsMachine } from "../packaging/windows/machine"
import { check as linux } from "../packaging/linux/check"
import { check as macos } from "../packaging/macos/check"
import { CHECKS, checkOptions, checkSums } from "../scripts/check"
import { DESKTOP, hostTarget, installer, installerName, KINDS, type Packaged, ROOT, TARGETS } from "../scripts/installers"
import type { Env } from "../scripts/try_app"
import { workspaceVersion } from "../scripts/version"

const folders: string[] = []
function folder(): string {
  const path = realpathSync.native(mkdtempSync(join(tmpdir(), "h7-check-")))
  folders.push(path)
  return path
}
afterEach(() => folders.splice(0).forEach((path) => rmSync(path, { recursive: true, force: true })))

test("the command line names a target of this system, the folder and the kinds", () => {
  const mac = "aarch64-apple-darwin"
  expect(checkOptions(["--folder", "/out"], mac, {})).toMatchObject({ target: mac, kinds: ["dmg"] })
  expect(checkOptions(["--folder", "/out", "--target", "x86_64-apple-darwin"], mac, {}).target).toBe("x86_64-apple-darwin")
  expect(checkOptions(["--folder", "/out", "--bundles", "deb"], "x86_64-unknown-linux-gnu", {}).kinds).toEqual(["deb"])
  expect(() => checkOptions([], mac, {})).toThrow("--folder")
  expect(() => checkOptions(["--folder", "/out", "--target", "x86_64-pc-windows-msvc"], mac, {})).toThrow("cannot be tried")
  expect(() => checkOptions(["--folder", "/out", "--target", "amiga"], mac, {})).toThrow("no such target")
  expect(() => checkOptions(["--folder", "/out", "--bundles", "deb"], mac, {})).toThrow("takes dmg")
})

test("on Windows, where the check installs for real, it is asked for outside CI", () => {
  const windows = "x86_64-pc-windows-msvc"
  expect(() => checkOptions(["--folder", "/out"], windows, { CI: "true" })).toThrow("--install")
  expect(checkOptions(["--folder", "/out", "--install"], windows, {}).kinds).toEqual(["nsis"])
  expect(checkOptions(["--folder", "/out"], windows, { GITHUB_ACTIONS: "true" }).kinds).toEqual(["nsis"])
})

test("the command ends with 1 and one line when an installer is missing, not as listed or no installer", () => {
  expect(CHECKS).toEqual({ linux, macos, windows: check })
  const out = folder()
  const target = hostTarget()
  const run = (...args: string[]) => {
    const done = Bun.spawnSync([process.execPath, join(DESKTOP, "scripts", "check.ts"), "--folder", out, "--install", ...args])
    return { code: done.exitCode, said: done.stdout.toString(), error: done.stderr.toString() }
  }
  const failed = (error: string) => ({ code: 1, said: "", error: expect.stringMatching(new RegExp(`^error: .*${error}`)) })
  expect(run()).toEqual(failed("is missing: npm run package makes it\\n$"))

  const version = workspaceVersion(readFileSync(join(ROOT, "Cargo.toml"), "utf8"))
  const kind = KINDS[TARGETS[target]][0]!
  const path = join(out, installerName(version, target, kind))
  writeFileSync(path, "no installer")
  writeFileSync(join(out, "SHA256SUMS"), "")
  expect(run("--bundles", kind)).toEqual(failed("SHA256SUMS does not have"))
  // Right in the list, so only the system's own check can tell.
  writeFileSync(join(out, "SHA256SUMS"), `${installer(kind, path).sha256}  ${installerName(version, target, kind)}\n`)
  expect(run("--bundles", kind)).toEqual(failed({ windows: "may ask for an administrator", macos: "hdiutil verify", linux: "not an ar archive" }[TARGETS[target]]))
}, 60_000)

test("SHA256SUMS has to list the installers as they are", () => {
  const out = folder()
  const path = join(out, "a.deb")
  writeFileSync(path, "abc")
  const packaged: Packaged = { version: "1.0.0", target: "x86_64-unknown-linux-gnu", folder: out, installers: [installer("deb", path)] }
  expect(() => checkSums(packaged)).toThrow("is missing")
  const sum = createHash("sha256").update("abc").digest("hex")
  writeFileSync(join(out, "SHA256SUMS"), `${"0".repeat(64)}  other.deb\n${sum}  a.deb\n`)
  checkSums(packaged)
  writeFileSync(join(out, "SHA256SUMS"), `${"0".repeat(64)}  a.deb\n`)
  expect(() => checkSums(packaged)).toThrow("as it is")
})

test("a folder holds what lies in it, as Windows compares paths", () => {
  expect(inside("C:\\Temp\\H7 App\\h7-server.exe", "c:\\temp\\H7 app")).toBe(true)
  expect(inside("C:\\Temp\\H7 App 2\\h7-server.exe", "C:\\Temp\\H7 App")).toBe(false)
})

test("PowerShell's answers are read", () => {
  const encode = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64")
  const none = { entry: null, remembered: false, links: [], data: [], processes: [], browsers: 0 }
  expect(readState(encode(none))).toEqual({ remembered: false, links: [], processes: [], browsers: 0 })
  const entry = { name: "H7 Desktop", version: "1", folder: "\"C:\\Jörg\"", uninstall: "u" }
  expect(readState(encode({ ...none, entry, data: ["a", "b"] }))).toMatchObject({ entry, data: "a and b" })
  expect(readRun("ended with 0\r\n")).toEqual({ code: 0, said: "" })
  expect(readRun("H7 is running!\r\nended with -2\r\n")).toEqual({ code: -2, said: "H7 is running!" })
  expect(() => readRun("")).toThrow("no exit code")
})

test("the names are the ones the installer gets", () => {
  expect(names()).toEqual({ product: "H7", publisher: "hkfe", id: "lol.adam.h7" })
})

/** What an installer may do wrong. */
interface Faults {
  /** The programs that run are not closed, so their files stay as they are, and it says nothing. */
  passesOver?: boolean
  /** Every h7-server is closed, by name. */
  closesByName?: boolean
  /** The uninstaller forgets this. */
  forgets?: "entry" | "remembered" | "links" | "data" | "LICENSE.txt"
  /** The uninstaller deletes the H7 home. */
  deletesHome?: boolean
  /** The installer deletes it. */
  installDeletesHome?: boolean
  /** The window's data stays when the window was open. */
  dataHeld?: boolean
  /** A program of the window's browser stays. */
  browserStays?: boolean
  /** This is not installed. */
  leavesOut?: string
  /** Its name in the list of installed apps. */
  name?: string
  version?: string
  /** The folder in the list of installed apps. */
  listedIn?: string
  uninstallsWith?: string
  /** The shortcuts, by what they open; both open the app by default. */
  links?: string[]
  /** The programs that run are closed, and their old files stay. */
  keepsOld?: boolean
  /** Shows none the first time the app is opened for good (1), or the second (2). */
  noWindow?: 1 | 2
  /** Its server has ended when it is to be uninstalled. */
  serverEnds?: boolean
  /** The exit code of the installer, and of the uninstaller. */
  code?: number
  uninstallCode?: number
  /** The app fails its smoke run. */
  smokeFails?: boolean
  /** The other h7-server cannot be stopped. */
  otherStays?: boolean
  /** Installed before the check. */
  already?: boolean
}

/** A Windows in memory, with the installed files on disk. */
class Fake implements Machine {
  patience = 60
  now: State = { remembered: false, links: [], processes: [], browsers: 0 }
  homes: string[] = []
  private pid = 1
  private opened = 0

  constructor(private readonly faults: Faults) {
    if (faults.already) this.now.entry = { name: "H7", version: "0", folder: "x", uninstall: "x" }
  }

  state(): State {
    return structuredClone(this.now)
  }

  private start(path: string, window = false): number {
    this.now.processes.push({ pid: ++this.pid, path, window })
    return this.pid
  }

  private closeIn(at: string) {
    if (this.faults.passesOver) return
    this.now.processes = this.now.processes.filter((p) => !(inside(p.path, at) || (this.faults.closesByName && p.path.endsWith("h7-server.exe"))))
  }

  run(file: string, args: string) {
    if (file.endsWith("uninstall.exe")) this.uninstall(dirname(file))
    else this.install(args.split("/D=")[1]!)
    return { code: (file.endsWith("uninstall.exe") ? this.faults.uninstallCode : this.faults.code) ?? 0, said: "" }
  }

  private install(at: string) {
    const { leavesOut, keepsOld, name = "H7 Desktop", version = "1.2.3", listedIn = at, uninstallsWith = join(at, "uninstall.exe"), installDeletesHome } = this.faults
    const old = keepsOld ? this.now.processes.map((p) => p.path) : []
    this.closeIn(at)
    mkdirSync(at, { recursive: true })
    for (const name of FILES) if (name !== leavesOut && !old.includes(join(at, name)) && !this.now.processes.some((p) => p.path === join(at, name))) writeFileSync(join(at, name), name)
    this.now.entry = { name, version, folder: `"${listedIn}"`, uninstall: `"${uninstallsWith}"` }
    if (installDeletesHome) for (const home of this.homes) rmSync(home, { recursive: true })
    this.now.remembered = true
    this.now.links = (this.faults.links ?? ["h7-desktop.exe", "h7-desktop.exe"]).map((name, i) => ({ path: `${["Start", "Desktop"][i]}/H7.lnk`, target: join(at, name) }))
  }

  private uninstall(at: string) {
    const { forgets, deletesHome, dataHeld, browserStays } = this.faults
    const open = this.now.processes.some((p) => p.window)
    this.closeIn(at)
    for (const name of readdirSync(at)) if (name !== forgets && !this.now.processes.some((p) => p.path === join(at, name))) rmSync(join(at, name))
    if (readdirSync(at).length === 0) rmSync(at, { recursive: true })
    if (forgets !== "entry") delete this.now.entry
    if (forgets !== "remembered") this.now.remembered = false
    if (forgets !== "links") this.now.links = []
    if (forgets !== "data" && !(dataHeld && open)) delete this.now.data
    if (browserStays && open) this.now.browsers = 1
    if (deletesHome) for (const home of this.homes) rmSync(home, { recursive: true })
  }

  async tryApp(app: string, _version: string, meanwhile: (home: string, env: Env) => Promise<void>) {
    if (this.faults.smokeFails) throw new Error("the smoke run's reason")
    const home = folder()
    this.homes.push(home)
    writeFileSync(join(home, "config.toml"), "")
    this.now.data = "data"
    this.start(join(dirname(app), "h7-server.exe"))
    await meanwhile(home, {})
    return "smoke: ok"
  }

  openApp(app: string) {
    const pid = this.start(app, ++this.opened !== this.faults.noWindow)
    if (this.opened === 2 && this.faults.serverEnds) this.now.processes = this.now.processes.filter((p) => p.path !== join(dirname(app), "h7-server.exe"))
    return { stop: () => void (this.now.processes = this.now.processes.filter((p) => p.pid !== pid)) }
  }

  async startServer(path: string) {
    const pid = this.start(path)
    return {
      answers: async () => this.now.processes.some((p) => p.pid === pid),
      stop: async () => {
        this.now.processes = this.now.processes.filter((p) => p.pid !== pid)
        if (this.faults.otherStays) throw new Error("the other server did not stop")
      },
    }
  }
}

async function checked(faults: Faults, level = "asInvoker", machine = new Fake(faults)): Promise<{ machine: Fake; said: string[] }> {
  const out = folder()
  const setup = join(out, "setup.exe")
  writeFileSync(setup, "MZ")
  appendFileSync(setup, `<requestedExecutionLevel level="${level}" uiAccess="false"/>`)
  const said: string[] = []
  const packaged: Packaged = { version: "1.2.3", target: "x86_64-pc-windows-msvc", folder: out, installers: [installer("nsis", setup)] }
  await check(packaged, (line) => said.push(line), machine)
  return { machine, said }
}

test("a good Windows installer passes, and nothing it or the check made is left", async () => {
  const { machine, said } = await checked({})
  expect(machine.now).toEqual({ remembered: false, links: [], processes: [], browsers: 0 })
  expect(said).toContain("smoke: ok")
  expect(existsSync(said[0]!.replace("installed into ", ""))).toBe(false)
})

const wrong: [string, Faults, string | RegExp][] = [
  ["does not close what runs", { passesOver: true }, "still runs"],
  ["closes every h7-server", { closesByName: true }, /^installing stopped the h7-server of another folder/],
  ["leaves its line in the list", { forgets: "entry" }, "the list of installed apps"],
  ["leaves its registry key", { forgets: "remembered" }, "its settings in the registry"],
  ["leaves its shortcuts", { forgets: "links" }, "the shortcut Start/H7.lnk"],
  ["leaves the app's data", { forgets: "data" }, "its data in data"],
  ["leaves a file", { forgets: "LICENSE.txt" }, "the folder "],
  ["deletes the H7 home", { deletesHome: true }, "deleted the H7 home"],
  ["leaves the app's data when its window was open", { dataHeld: true }, "still: its data in data"],
  ["leaves a program of the window's browser", { browserStays: true }, "1 running programs of WebView2"],
  ["deletes the H7 home while installing", { installDeletesHome: true }, "installing touched the H7 home"],
  ["fails", { code: 2 }, "/S ended with 2"],
  ["fails to uninstall", { uninstallCode: 2 }, "uninstall.exe /S ended with 2"],
  ["leaves the server out", { leavesOut: "h7-server.exe" }, "after installing: h7-server.exe is not in "],
  ["leaves a licence out", { leavesOut: "THIRD-PARTY.txt" }, "THIRD-PARTY.txt is not in "],
  ["has the terminal H7's name", { name: "H7" }, "calls it H7, not H7 Desktop"],
  ["says another version", { version: "0" }, "says version 0, not 1.2.3"],
  ["says another folder", { listedIn: "C:\\\\Other" }, "says it is in "],
  ["says another uninstaller", { uninstallsWith: "other.exe" }, "uninstalls with "],
  ["makes one shortcut", { links: ["h7-desktop.exe"] }, "there are 1 shortcuts"],
  ["makes a shortcut to the server", { links: ["h7-desktop.exe", "h7-server.exe"] }, "the shortcut Desktop/H7.lnk opens "],
  ["closes the programs and keeps the old ones", { keepsOld: true }, "did not replace "],
  ["shows no window", { noWindow: 1 }, "it shows no window"],
  ["shows no window after an update", { noWindow: 2 }, "it shows no window"],
  ["has no server to uninstall over", { serverEnds: true }, "nothing to uninstall over"],
  ["finds H7 installed already", { already: true }, "uninstall it first"],
]
for (const [what, faults, message] of wrong) {
  test(`a Windows installer that ${what} does not pass`, async () => {
    await expect(checked(faults)).rejects.toThrow(message)
  })
}

test("after a failed check H7 is uninstalled again, and the reason comes first", async () => {
  const faults: Faults = { smokeFails: true, otherStays: true }
  const machine = new Fake(faults)
  await expect(checked(faults, "asInvoker", machine)).rejects.toThrow(/^the smoke run's reason\nand while cleaning up: the other server did not stop$/)
  expect(machine.now).toEqual({ remembered: false, links: [], processes: [], browsers: 0 })
})

test("a Windows installer that asks for an administrator does not pass", async () => {
  await expect(checked({}, "requireAdministrator")).rejects.toThrow("administrator")
})

// Needs a built h7-server and fake-claude, as test/server.e2e.test.ts does.
const SERVER = process.env.H7_SERVER
test.skipIf(!SERVER)("the other server of the check answers until it is stopped", async () => {
  process.env.FAKE_CLAUDE ??= join(dirname(SERVER!), `fake-claude${process.platform === "win32" ? ".exe" : ""}`)
  const server = await windowsMachine().startServer(SERVER!, join(folder(), "of its own"))
  try {
    expect(await server.answers()).toBe(true)
  } finally {
    await server.stop()
  }
  expect(await server.answers()).toBe(false)
}, 60_000)
