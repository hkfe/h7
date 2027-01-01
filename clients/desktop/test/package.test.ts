import { afterEach, expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { DESKTOP, ENDS, hostTarget, installerName, isTarget, type Kind, packagedIn, ROOT, type Target, TARGETS } from "../scripts/installers"
import { debBytes } from "../packaging/linux/making"
import { readDeb } from "../packaging/linux/deb"
import { type Machine, missing, oneVersion, packageApp, packageOptions, sums, thisMachine } from "../scripts/package"

const LINUX = "x86_64-unknown-linux-gnu"
const WINDOWS = "x86_64-pc-windows-msvc"
const MAC = "aarch64-apple-darwin"
const INTEL_MAC = "x86_64-apple-darwin"

/** Older files where tauri takes the server and the licences from. */
function leaveOld(root: string): void {
  const stage = join(root, "clients", "desktop", "src-tauri", "target", "package")
  mkdirSync(stage, { recursive: true })
  writeFileSync(join(stage, "h7-server-old"), "")
}

const temporary: string[] = []
afterEach(() => {
  for (const folder of temporary.splice(0)) rmSync(folder, { recursive: true, force: true })
})
function temp(): string {
  const folder = mkdtempSync(join(tmpdir(), "h7-package-"))
  temporary.push(folder)
  return folder
}

/** A repository with only what packageApp reads. */
function repository(versions: { package?: string; lock?: string; inner?: string; crate?: string } = {}, all = "1.2.3"): string {
  const root = temp()
  const desktop = join(root, "clients", "desktop")
  const files = {
    [join(root, "Cargo.toml")]: `[workspace.package]\nversion = "${all}"\n`,
    [join(desktop, "package.json")]: JSON.stringify({ version: versions.package ?? all }),
    [join(desktop, "package-lock.json")]: JSON.stringify({ version: versions.lock ?? all, packages: { "": { version: versions.inner ?? all } } }),
    [join(desktop, "src-tauri", "Cargo.toml")]: `[package]\nversion = "${versions.crate ?? all}"\n\n[dependencies]\nx = { version = "9" }\n`,
    [join(desktop, "src-tauri", "tauri.macos.conf.json")]: '{"bundle":{"macOS":{"minimumSystemVersion":"12.3"}}}',
  }
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(path), { recursive: true })
    writeFileSync(path, text)
  }
  return root
}

interface Lacking {
  /** How the command lines begin that fail here. */
  without?: string[]
  /** What the built server's --version prints. */
  says?: string
  /** How many files tauri makes of each kind. */
  makes?: number
  os?: string
  has?: (path: string) => boolean
  /** The .deb tauri makes. */
  deb?: Uint8Array
}

/** A machine that has everything, and makes small files where cargo and tauri would build. */
function machine(root: string, host: Target, { without = [], says = "h7-server 1.2.3", makes = 1, os = "ID=ubuntu\n", has = () => true, deb }: Lacking = {}) {
  const steps: { line: string; cwd: string; env: Record<string, string> }[] = []
  const asked: string[] = []
  const staged: string[] = []
  const core = join(root, "clients", "desktop", "src-tauri")
  const fake: Machine = {
    host,
    has,
    licences: (target) => ({ own: "MIT", others: `for ${target}` }),
    ask(command, args, cwd) {
      const line = [command, ...args].join(" ")
      asked.push(line)
      if (without.some((start) => line.startsWith(start))) return undefined
      if (args[0] === "metadata") return JSON.stringify({ target_directory: join(cwd, "target") })
      if (command === "cat") return os
      return /h7-server(\.exe)?$/.test(command) ? says : "yes"
    },
    run(command, args, cwd, env = {}) {
      steps.push({ line: [command, ...args].join(" "), cwd, env })
      const target = args[args.indexOf("--target") + 1] as Target
      if (command === "cargo") {
        const release = join(root, "target", target, "release")
        mkdirSync(release, { recursive: true })
        writeFileSync(join(release, TARGETS[target] === "windows" ? "h7-server.exe" : "h7-server"), `server for ${target}`)
      } else if (args.includes("--bundles")) {
        if (without.includes("network")) throw new Error("tauri failed (1)")
        staged.push(...readdirSync(join(core, "target", "package")).sort())
        for (const kind of args[args.indexOf("--bundles") + 1]!.split(",") as Kind[]) {
          const folder = join(core, "target", target, "release", "bundle", kind)
          mkdirSync(folder, { recursive: true })
          for (let n = 0; n < makes; n++) writeFileSync(join(folder, `H7_${n}${ENDS[kind]}`), kind === "deb" && deb ? deb : `${kind} for ${target}`)
          // tauri leaves its tools beside the installer.
          writeFileSync(join(folder, "bundle.sh"), "")
        }
      }
    },
  }
  return { fake, steps, asked, staged }
}

test("an installer is named as the releases' archives are", () => {
  expect(installerName("0.5.0", WINDOWS, "nsis")).toBe("h7-desktop-0.5.0-x86_64-pc-windows-msvc-setup.exe")
  expect(installerName("0.5.0", LINUX, "appimage")).toBe("h7-desktop-0.5.0-x86_64-unknown-linux-gnu.AppImage")
  expect(hostTarget("darwin", "arm64")).toBe(MAC)
  expect(() => hostTarget("freebsd", "x64")).toThrow("freebsd")
  expect(isTarget("toString")).toBe(false)
})

test("what was packaged is found by its names, and a missing file is said", () => {
  const folder = temp()
  writeFileSync(join(folder, "h7-desktop-1.2.3-x86_64-unknown-linux-gnu.deb"), "abc")
  const [deb] = packagedIn(folder, "1.2.3", LINUX, ["deb"]).installers
  expect(deb).toMatchObject({ kind: "deb", size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" })
  expect(() => packagedIn(folder, "1.2.3", LINUX, ["appimage"])).toThrow("AppImage is missing")
})

test("the command line: this machine's target and all its kinds, unless told otherwise", () => {
  expect(packageOptions([], LINUX)).toEqual({ target: LINUX, kinds: ["deb"], out: undefined })
  expect(packageOptions(["--target", INTEL_MAC, "--out", "x"], MAC)).toEqual({ target: INTEL_MAC, kinds: ["dmg"], out: "x" })
  expect(packageOptions(["--bundles", "deb"], LINUX).kinds).toEqual(["deb"])
  expect(packageOptions(["--bundles", " deb,deb"], LINUX).kinds).toEqual(["deb"])
  // See KINDS.
  expect(() => packageOptions(["--bundles", "deb,appimage"], LINUX)).toThrow('takes deb, not "appimage"')
  expect(() => packageOptions(["--bundles", "deb,nsis"], LINUX)).toThrow('takes deb, not "nsis"')
  expect(() => packageOptions(["--bundles", ""], LINUX)).toThrow("takes deb")
  expect(() => packageOptions(["--target", "sparc"], LINUX)).toThrow("no such target: sparc")
  expect(() => packageOptions(["--out="], LINUX)).toThrow("names no folder")
  expect(() => packageOptions(["--publish"], LINUX)).toThrow("--publish")
})

test("every file that carries the version must carry the same", () => {
  expect(oneVersion(repository())).toBe("1.2.3")
  for (const [wrong, named] of [
    [{ package: "1.2.4" }, "package.json: 1.2.4"],
    [{ lock: "1.2.4" }, "package-lock.json: 1.2.4"],
    [{ inner: "1.2.4" }, "package-lock.json (packages): 1.2.4"],
    [{ crate: "1.2.4" }, "src-tauri/Cargo.toml: 1.2.4"],
  ] as const) {
    expect(() => oneVersion(repository(wrong))).toThrow(named)
  }
})

test("the versions of this repository agree", () => {
  expect(oneVersion(ROOT)).toMatch(/^\d+\.\d+\.\d+/)
})

test("what is missing is named with its cure, all at once", () => {
  const root = repository()
  const lacks = (target: Target, host: Target, kinds: Kind[], lacking: Lacking = {}) => missing({ target, kinds }, machine(root, host, lacking).fake, root).join("\n")
  expect(lacks(LINUX, LINUX, ["deb", "appimage"])).toBe("")
  expect(lacks(MAC, MAC, ["dmg"])).toBe("")
  expect(lacks(WINDOWS, WINDOWS, ["nsis"])).toBe("")

  const all = lacks(LINUX, LINUX, ["deb", "appimage"], { without: ["cargo", "pkg-config --exists", "file", "dpkg-architecture"], has: () => false })
  for (const cure of ["https://rustup.rs", "npm ci", "libwebkit2gtk-4.1-dev", "package file", "dpkg-dev"]) expect(all).toContain(cure)
  expect(lacks(LINUX, LINUX, ["deb"], { without: ["pkg-config"] })).toContain("package pkg-config")
  expect(lacks(MAC, MAC, ["dmg"], { without: ["xcode-select"] })).toContain("xcode-select --install")
  expect(lacks(INTEL_MAC, MAC, ["dmg"], { has: (path) => path !== "yes" })).toContain(`rustup target add ${INTEL_MAC}`)
})

test("only the AppImage needs file, and dpkg-dev only where its GTK step asks for it", () => {
  const root = repository()
  const without = ["file", "dpkg-architecture"]
  expect(missing({ target: LINUX, kinds: ["deb"] }, machine(root, LINUX, { without }).fake, root)).toEqual([])
  const fedora = machine(root, LINUX, { without, os: "NAME=Fedora\nID=fedora\nID_LIKE=debian\n" })
  expect(missing({ target: LINUX, kinds: ["appimage"] }, fedora.fake, root)).toEqual(["file: install the package file (for the AppImage)"])
})

test("a target of another system, or of another processor on Linux, is refused", () => {
  const root = repository()
  const refused = (target: Target, host: Target, kinds: Kind[]) => missing({ target, kinds }, machine(root, host).fake, root)
  expect(refused(WINDOWS, MAC, ["nsis"])).toEqual([`${WINDOWS} cannot be built on ${MAC}: run this on Windows`])
  expect(refused("aarch64-unknown-linux-gnu", LINUX, ["deb"])[0]).toContain("Linux with that processor")
  expect(refused("aarch64-pc-windows-msvc", WINDOWS, ["nsis"])).toEqual([])
})

test("one run: the server is staged under tauri's name and the files come out with ours", () => {
  const root = repository()
  leaveOld(root)
  const { fake, steps, staged } = machine(root, LINUX)
  const out = join(root, "out")
  const made = packageApp({ target: LINUX, kinds: ["deb"], out }, fake, root)

  expect(staged).toEqual(["LICENSE.txt", "THIRD-PARTY.txt", "h7-desktop", `h7-server-${LINUX}`])
  const stage = join(root, "clients", "desktop", "src-tauri", "target", "package")
  expect(readFileSync(join(stage, `h7-server-${LINUX}`), "utf8")).toBe(`server for ${LINUX}`)
  expect(readFileSync(join(stage, "LICENSE.txt"), "utf8")).toBe("MIT")
  expect(readFileSync(join(stage, "THIRD-PARTY.txt"), "utf8")).toBe(`for ${LINUX}`)

  expect(steps.map((step) => step.cwd)).toEqual([join(root, "clients", "desktop"), root, join(root, "clients", "desktop")])
  expect(steps[0]!.line).toEndWith(" run build:page")
  expect(steps[1]!.line).toBe(`cargo build --locked --release -p h7-server --target ${LINUX}`)
  expect(steps[1]!.env).toEqual({})
  expect(steps[2]!.line).toContain(`build --ci --no-sign --target ${LINUX} --bundles deb --config ${join(root, "clients", "desktop", "src-tauri", "tauri.package.conf.json")} --config `)
  expect(steps[2]!.line).toContain('{"build":{"beforeBuildCommand":null}} --config ')
  expect(steps[2]!.env).toEqual({ CI: "true" })

  expect(made).toEqual(packagedIn(out, "1.2.3", LINUX))
  expect(readdirSync(out).sort()).toEqual(["SHA256SUMS", `h7-desktop-1.2.3-${LINUX}.deb`])
  const [deb] = made.installers
  expect(readFileSync(join(out, "SHA256SUMS"), "utf8")).toBe(`${deb!.sha256}  h7-desktop-1.2.3-${LINUX}.deb\n`)
})

test("the .deb has both programs in a folder of its own, and /usr/bin starts the app from there", () => {
  const root = repository()
  const { fake, steps } = machine(root, LINUX)
  packageApp({ target: LINUX, kinds: ["deb"] }, fake, root)
  const core = join(root, "clients", "desktop", "src-tauri")
  const { bundle } = JSON.parse(steps[2]!.line.split(" --config ").at(-1)!.replace(" -- --locked", ""))
  // The terminal H7's package has /usr/bin/h7-server.
  expect(bundle.externalBin).toEqual([])
  expect(bundle.linux.deb.files).toEqual({
    "/usr/bin/h7-desktop": "target/package/h7-desktop",
    "/usr/lib/h7-desktop/h7-desktop": join(core, "target", LINUX, "release", "h7-desktop"),
    "/usr/lib/h7-desktop/h7-server": `target/package/h7-server-${LINUX}`,
  })
  if (process.platform === "win32") return
  // Unpacked anywhere, through a link and with its arguments as they are.
  const usr = join(root, "a folder", "usr")
  for (const dir of ["bin", "lib/h7-desktop"]) mkdirSync(join(usr, dir), { recursive: true })
  copyFileSync(join(core, "target", "package", "h7-desktop"), join(usr, "bin", "h7-desktop"))
  writeFileSync(join(usr, "lib/h7-desktop/h7-desktop"), '#!/bin/sh\nprintf "%s|" "$0" "$@"\n', { mode: 0o755 })
  symlinkSync(join(usr, "bin", "h7-desktop"), join(root, "link"))
  const said = spawnSync(join(root, "link"), ["--smoke", "a  b"], { encoding: "utf8" }).stdout
  expect(said).toMatch(/\/a folder\/usr\/bin\/\.\.\/lib\/h7-desktop\/h7-desktop\|--smoke\|a  b\|$/)
})

test("Windows: the server keeps its .exe, and the default folder is in cargo's", () => {
  const root = repository()
  const { fake, staged } = machine(root, WINDOWS)
  const made = packageApp({ target: WINDOWS, kinds: ["nsis"] }, fake, root)
  expect(staged).toContain(`h7-server-${WINDOWS}.exe`)
  expect(made.installers[0]!.path).toBe(join(root, "clients", "desktop", "src-tauri", "target", "installers", `h7-desktop-1.2.3-${WINDOWS}-setup.exe`))
})

test("macOS: the server is built for the app's oldest system, and both processors share a folder", () => {
  const root = repository()
  const out = join(root, "out")
  const { fake, steps } = machine(root, MAC)
  packageApp({ target: MAC, kinds: ["dmg"], out }, fake, root)
  packageApp({ target: INTEL_MAC, kinds: ["dmg"], out }, fake, root)
  // Again, as after a change: its line is replaced, not added.
  packageApp({ target: MAC, kinds: ["dmg"], out }, fake, root)
  expect(steps[1]!.env).toEqual({ MACOSX_DEPLOYMENT_TARGET: "12.3" })
  const names = readFileSync(join(out, "SHA256SUMS"), "utf8").trim().split("\n").map((line) => line.split("  ")[1])
  expect(names).toEqual([`h7-desktop-1.2.3-${MAC}.dmg`, `h7-desktop-1.2.3-${INTEL_MAC}.dmg`])
})

test("a server of another version, a testkit build or one that does not start is not packed", () => {
  for (const [lacking, said] of [
    [() => ({ says: "h7-server 1.2.2" }), '"h7-server 1.2.2"'],
    [() => ({ says: "h7-server 1.2.3+testkit" }), "+testkit"],
    [(root: string) => ({ without: [join(root, "target")] }), "does not start"],
  ] as [(root: string) => Lacking, string][]) {
    const root = repository()
    const { fake, steps } = machine(root, LINUX, lacking(root))
    expect(() => packageApp({ target: LINUX, kinds: ["deb"] }, fake, root)).toThrow(said)
    expect(steps).toHaveLength(2)
  }
})

test("an Intel server is asked for its version only where Rosetta runs it", () => {
  const root = repository()
  for (const [without, times] of [[["/usr/bin/arch"], 0], [[], 1]] as [string[], number][]) {
    const { fake, asked } = machine(root, MAC, { without })
    packageApp({ target: INTEL_MAC, kinds: ["dmg"] }, fake, root)
    expect(asked.filter((line) => line.endsWith("h7-server --version"))).toHaveLength(times)
  }
})

test("nothing is built when something is missing or the versions differ", () => {
  const root = repository()
  const poor = machine(root, MAC, { without: ["xcode-select"] })
  expect(() => packageApp({ target: MAC, kinds: ["dmg"] }, poor.fake, root)).toThrow("Apple's command line tools")
  expect(poor.steps).toEqual([])
  const other = repository({ crate: "1.2.2" })
  const rich = machine(other, MAC)
  expect(() => packageApp({ target: MAC, kinds: ["dmg"] }, rich.fake, other)).toThrow("src-tauri/Cargo.toml: 1.2.2")
  expect(rich.steps).toEqual([])
})

test("a failure while packing says what tauri needs the internet for, where it does", () => {
  const root = repository()
  const failing = (host: Target, kinds: Kind[]) => () => packageApp({ target: host, kinds }, machine(root, host, { without: ["network"] }).fake, root)
  expect(failing(WINDOWS, ["nsis"])).toThrow("NSIS from github.com")
  expect(failing(LINUX, ["appimage"])).toThrow("linuxdeploy from github.com")
  expect(failing(MAC, ["dmg"])).toThrow(/^tauri failed \(1\)$/)
})

test("tauri must have made exactly one file of each kind, and an old one is not taken for it", () => {
  const root = repository()
  const old = join(root, "clients", "desktop", "src-tauri", "target", LINUX, "release", "bundle", "deb")
  mkdirSync(old, { recursive: true })
  writeFileSync(join(old, "H7_old.deb"), "old")
  const out = join(root, "out")
  for (const makes of [0, 2]) {
    expect(() => packageApp({ target: LINUX, kinds: ["deb"], out }, machine(root, LINUX, { makes }).fake, root)).toThrow(`found ${makes}`)
    expect(existsSync(join(out, "SHA256SUMS"))).toBe(false)
  }
  packageApp({ target: LINUX, kinds: ["deb"], out }, machine(root, LINUX).fake, root)
  expect(readFileSync(join(out, `h7-desktop-1.2.3-${LINUX}.deb`), "utf8")).toBe(`deb for ${LINUX}`)
})

test("a .deb of a pre-release has the version dpkg sorts before the release", () => {
  const root = repository({}, "1.2.3-rc.1")
  const out = join(root, "out")
  const { fake } = machine(root, LINUX, { says: "h7-server 1.2.3-rc.1", deb: debBytes({ version: "1.2.3-rc.1" }) })
  const made = packageApp({ target: LINUX, kinds: ["deb"], out }, fake, root)
  // The file keeps H7's own.
  expect(readdirSync(out)).toContain(`h7-desktop-1.2.3-rc.1-${LINUX}.deb`)
  expect(readDeb(readFileSync(made.installers[0]!.path)).control.Version).toBe("1.2.3~rc.1")
})

test("the command ends with 1 and one line for what it cannot do, and a failed step stops it", () => {
  const done = Bun.spawnSync([process.execPath, join(DESKTOP, "scripts", "package.ts"), "--target", "amiga"])
  expect({ code: done.exitCode, error: done.stderr.toString() }).toEqual({ code: 1, error: expect.stringMatching(/^error: no such target: amiga .*\n$/) })
  const { run, ask } = thisMachine()
  const exits = (code: number) => ["-e", `console.log("said"); process.exit(${code})`]
  expect(() => run(process.execPath, exits(3), DESKTOP)).toThrow("failed (3)")
  expect(() => run(join(DESKTOP, "none"), [], DESKTOP)).toThrow("cannot run ")
  run(process.execPath, exits(0), DESKTOP)
  expect(ask(process.execPath, exits(0), DESKTOP)).toBe("said")
  expect(ask(process.execPath, exits(3), DESKTOP)).toBeUndefined()
})

test("SHA256SUMS drops files that are gone and lines that are none", () => {
  const [a, b, c] = ["a".repeat(64), "b".repeat(64), "c".repeat(64)]
  const before = `${a}  kept.dmg\r\n${b}  gone.dmg\nnot a line\n${b}  new.deb\n`
  expect(sums(before, [{ kind: "deb", path: join("x", "new.deb"), size: 1, sha256: c }], (name) => name !== "gone.dmg")).toBe(`${a}  kept.dmg\n${c}  new.deb\n`)
})
