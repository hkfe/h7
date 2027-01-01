// Builds the installers for this system: `npm run package`. It builds
// h7-server, the page and the app, has tauri pack them, and puts the files
// with clear names and a SHA256SUMS into one folder. Nothing is signed or
// published.

import { spawnSync } from "node:child_process"
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { basename, join, resolve } from "node:path"
import { parseArgs } from "node:util"

import { debVersion, withDebVersion } from "../packaging/linux/deb"
import { ENDS, hostTarget, type Installer, installer, installerName, type Kind, kindsNamed, type Packaged, ROOT, type Target, targetNamed, TARGETS } from "./installers"
import { license, notices } from "./notices"
import { isServer, workspaceVersion } from "./version"

const USAGE = `npm run package -- [--target T] [--bundles KIND,KIND] [--out FOLDER]
  --target   ${Object.keys(TARGETS).join(", ")}; this machine's by default
  --bundles  nsis (Windows), dmg (macOS), deb (Linux); all of the system's by default
  --out      the folder for the finished files; "installers" in cargo's target folder by default`

export interface PackageOptions {
  target: Target
  kinds: readonly Kind[]
  /** Where the finished files go; the `installers` folder in the app's target folder by default. */
  out?: string
}

/** What packageApp needs of the machine, so a test can run it without building. */
export interface Machine {
  host: Target
  /** Runs a step, its output shown; throws when it fails. */
  run(command: string, args: string[], cwd: string, env?: Record<string, string>): void
  /** What a command prints, or undefined when it is not there or fails. */
  ask(command: string, args: string[], cwd: string): string | undefined
  has(path: string): boolean
  licences(target: Target): { own: string; others: string }
}

export const thisMachine = (): Machine => ({
  host: hostTarget(),
  run(command, args, cwd, env = {}) {
    const done = spawnSync(command, args, { cwd, stdio: "inherit", env: { ...process.env, ...env } })
    if (done.error) throw new Error(`cannot run ${command}: ${done.error.message}`)
    if (done.status !== 0) throw new Error(`${basename(command)} ${args.join(" ")} failed (${done.status ?? done.signal})`)
  },
  ask(command, args, cwd) {
    const done = spawnSync(command, args, { cwd, encoding: "utf8", maxBuffer: 1 << 28 })
    return done.status === 0 ? done.stdout.trim() : undefined
  },
  has: existsSync,
  licences: (target) => ({ own: license(), others: notices(target) }),
})

/** The command line's options. */
export function packageOptions(argv: string[], host: Target): PackageOptions {
  const { values } = parseArgs({ args: argv, options: { target: { type: "string" }, bundles: { type: "string" }, out: { type: "string" } } })
  if (values.out === "") throw new Error("--out names no folder")
  const target = targetNamed(values.target, host)
  return { target, kinds: kindsNamed(values.bundles, target), out: values.out }
}

/**
 * H7's version, which the server, the page and the app must share: the app
 * takes its own from src-tauri/Cargo.toml, so one left behind would give an
 * installer whose name and content disagree.
 */
export function oneVersion(root: string): string {
  const read = (path: string) => readFileSync(join(root, path), "utf8")
  const version = workspaceVersion(read("Cargo.toml"))
  const lock = JSON.parse(read("clients/desktop/package-lock.json")) as { version?: string; packages?: Record<string, { version?: string }> }
  const others: [string, string | undefined][] = [
    ["clients/desktop/package.json", (JSON.parse(read("clients/desktop/package.json")) as { version?: string }).version],
    ["clients/desktop/package-lock.json", lock.version],
    ["clients/desktop/package-lock.json (packages)", lock.packages?.[""]?.version],
    ["clients/desktop/src-tauri/Cargo.toml", (Bun.TOML.parse(read("clients/desktop/src-tauri/Cargo.toml")) as { package?: { version?: string } }).package?.version],
  ]
  const wrong = others.filter(([, found]) => found !== version)
  if (wrong.length) {
    const lines = wrong.map(([path, found]) => `  ${path}: ${found ?? "none"}`)
    throw new Error(`Cargo.toml says H7 is ${version}, but\n${lines.join("\n")}\n.github/scripts/release.py set-version sets them all`)
  }
  return version
}

/** What this machine lacks for the job, each with its cure; all of it at once, not one per try. */
export function missing({ target, kinds }: PackageOptions, machine: Machine, root: string): string[] {
  const { host } = machine
  const system = TARGETS[target]
  // Linux links the system's own WebKitGTK, so it builds for its own processor only.
  if (TARGETS[host] !== system || (system === "linux" && host !== target)) {
    return [`${target} cannot be built on ${host}: run this on ${{ windows: "Windows", macos: "macOS", linux: "Linux with that processor" }[system]}`]
  }
  const lacks: string[] = []
  const works = (command: string, ...args: string[]) => machine.ask(command, args, root) !== undefined
  if (!works("cargo", "--version")) lacks.push("cargo: install Rust from https://rustup.rs")
  else {
    const library = machine.ask("rustc", ["--print", "target-libdir", "--target", target], root)
    if (!library || !machine.has(library)) lacks.push(`Rust's standard library for ${target}: run \`rustup target add ${target}\` in the repository`)
  }
  const modules = join(root, "clients", "desktop", "node_modules")
  if (![join("@tauri-apps", "cli", "tauri.js"), join("vite", "package.json")].every((path) => machine.has(join(modules, path)))) {
    lacks.push("the npm packages: run `npm ci` in clients/desktop")
  }
  // On Windows rustc itself says what to install when Microsoft's linker is not there.
  if (system === "macos" && !works("xcode-select", "-p")) lacks.push("Apple's command line tools: run `xcode-select --install`")
  if (system === "linux") {
    if (!works("pkg-config", "--version")) lacks.push("pkg-config: install the package pkg-config")
    else if (!works("pkg-config", "--exists", "webkit2gtk-4.1", "gtk+-3.0")) {
      lacks.push("WebKitGTK 4.1 and GTK 3 to build with: install libwebkit2gtk-4.1-dev and libgtk-3-dev (their names on Debian and Ubuntu)")
    }
    if (kinds.includes("appimage")) {
      if (!works("file", "--version")) lacks.push("file: install the package file (for the AppImage)")
      // Its GTK step asks for this one on these two systems only.
      const debian = /^ID="?(debian|ubuntu)"?$/m.test(machine.ask("cat", ["/etc/os-release"], root) ?? "")
      if (debian && !works("dpkg-architecture", "--version")) lacks.push("dpkg-architecture: install the package dpkg-dev (for the AppImage)")
    }
  }
  return lacks
}

/** Whether this machine can start a program made for `target`: its own, and Intel's on a Mac with Rosetta. */
function runsHere(target: Target, machine: Machine, root: string): boolean {
  if (target === machine.host) return true
  return machine.host === "aarch64-apple-darwin" && target === "x86_64-apple-darwin" && machine.ask("/usr/bin/arch", ["-x86_64", "/usr/bin/true"], root) !== undefined
}

/** SHA256SUMS with the new files in it. Those of another target made into the same folder stay. */
export function sums(before: string, installers: readonly Installer[], there: (name: string) => boolean): string {
  const lines = new Map<string, string>()
  for (const line of before.split(/\r?\n/)) {
    const [, sha256, name] = /^([0-9a-f]{64}) [ *](.+)$/.exec(line) ?? []
    if (sha256 && name && there(name)) lines.set(name, sha256)
  }
  for (const { path, sha256 } of installers) lines.set(basename(path), sha256)
  return [...lines].sort(([a], [b]) => (a < b ? -1 : 1)).map(([name, sha256]) => `${sha256}  ${name}\n`).join("")
}

/** Where cargo builds the workspace in `cwd`: asked, not guessed. */
function targetDir(machine: Machine, cwd: string): string {
  const said = machine.ask("cargo", ["metadata", "--no-deps", "--format-version", "1"], cwd)
  if (said === undefined) throw new Error(`cargo metadata failed in ${cwd}`)
  return (JSON.parse(said) as { target_directory: string }).target_directory
}

/** The oldest macOS the app says it runs on; h7-server is built for the same one. */
function oldestMacos(core: string): string {
  const conf = JSON.parse(readFileSync(join(core, "tauri.macos.conf.json"), "utf8")) as { bundle?: { macOS?: { minimumSystemVersion?: string } } }
  const version = conf.bundle?.macOS?.minimumSystemVersion
  if (!version) throw new Error("tauri.macos.conf.json has no bundle.macOS.minimumSystemVersion")
  return version
}

/** What tauri fetches by itself, once per machine: the usual reason for a failure without a network. */
const FETCHED: Partial<Record<Kind, string>> = {
  nsis: "NSIS from github.com and Microsoft's WebView2 installer",
  appimage: "linuxdeploy from github.com",
}

/** The .deb's /usr/bin/h7-desktop. Not a link: tauri packs the file a link names. */
const LAUNCHER = `#!/bin/sh
# h7-server lies beside the app, and /usr/bin/h7-server is the terminal H7's.
exec "$(dirname "$(readlink -f "$0")")/../lib/h7-desktop/h7-desktop" "$@"
`

/**
 * What the .deb needs besides tauri.package.conf.json: tauri puts every
 * program into /usr/bin, where H7's other package, `h7`, has an h7-server
 * already (.github/scripts/packages.py), and dpkg refuses the second one.
 */
function debConfig(app: string, target: Target): string {
  const files = {
    "/usr/bin/h7-desktop": "target/package/h7-desktop",
    "/usr/lib/h7-desktop/h7-desktop": app,
    "/usr/lib/h7-desktop/h7-server": `target/package/h7-server-${target}`,
  }
  return JSON.stringify({ bundle: { externalBin: [], linux: { deb: { files } } } })
}

export function packageApp(options: PackageOptions, machine: Machine = thisMachine(), root = ROOT): Packaged {
  const { target, kinds, out } = options
  const desktop = join(root, "clients", "desktop")
  const core = join(desktop, "src-tauri")
  // Where tauri.package.conf.json takes the server and the licences from.
  const stage = join(core, "target", "package")
  const exe = TARGETS[target] === "windows" ? ".exe" : ""

  // The quick steps first: what is wrong shows before the long builds.
  const version = oneVersion(root)
  const lacks = missing(options, machine, root)
  if (lacks.length) throw new Error(`cannot build the installers here:\n${lacks.map((lack) => `  ${lack}`).join("\n")}`)
  const licences = machine.licences(target)
  machine.run(process.execPath, ["run", "build:page"], desktop)

  const oldest: Record<string, string> = TARGETS[target] === "macos" ? { MACOSX_DEPLOYMENT_TARGET: oldestMacos(core) } : {}
  machine.run("cargo", ["build", "--locked", "--release", "-p", "h7-server", "--target", target], root, oldest)
  const server = join(targetDir(machine, root), target, "release", `h7-server${exe}`)
  if (runsHere(target, machine, root)) {
    // Not only the number: a testkit build says "+testkit" here and must not go out.
    const said = machine.ask(server, ["--version"], root)
    if (!isServer(said, version)) throw new Error(`${server} --version says "${said ?? "nothing: it does not start"}", not "h7-server ${version}"`)
  }

  rmSync(stage, { recursive: true, force: true })
  mkdirSync(stage, { recursive: true })
  // tauri takes the target's name off again: beside the app it is h7-server.
  copyFileSync(server, join(stage, `h7-server-${target}${exe}`))
  writeFileSync(join(stage, "LICENSE.txt"), licences.own)
  writeFileSync(join(stage, "THIRD-PARTY.txt"), licences.others)

  if (kinds.includes("deb")) writeFileSync(join(stage, "h7-desktop"), LAUNCHER, { mode: 0o755 })

  const built = targetDir(machine, core)
  const bundles = join(built, target, "release", "bundle")
  for (const kind of kinds) rmSync(join(bundles, kind), { recursive: true, force: true })
  // tauri's own script, not `run tauri`: no shell in between that could take
  // the quotes out of the JSON. Bun runs it where there is no node.
  const node = machine.ask("node", ["--version"], root) === undefined ? process.execPath : "node"
  const tauri = join(desktop, "node_modules", "@tauri-apps", "cli", "tauri.js")
  // The page is built above: a machine without npm packs too.
  const config = ["--config", join(core, "tauri.package.conf.json"), "--config", '{"build":{"beforeBuildCommand":null}}']
  if (kinds.includes("deb")) config.push("--config", debConfig(join(built, target, "release", "h7-desktop"), target))
  try {
    // CI=true: tauri then leaves Finder alone, which it would otherwise open
    // and steer to arrange the dmg's window. The dmg is the same everywhere so.
    machine.run(node, [tauri, "build", "--ci", "--no-sign", "--target", target, "--bundles", kinds.join(","), ...config, "--", "--locked"], desktop, { CI: "true" })
  } catch (error) {
    const fetched = kinds.flatMap((kind) => FETCHED[kind] ?? [])
    if (!fetched.length) throw error
    throw new Error(`${(error as Error).message}\nIf a download failed above: tauri fetches ${fetched.join(" and ")} the first time, which needs the internet`)
  }

  const folder = resolve(out ?? join(built, "installers"))
  mkdirSync(folder, { recursive: true })
  const installers = kinds.map((kind): Installer => {
    const from = join(bundles, kind)
    const made = existsSync(from) ? readdirSync(from).filter((name) => name.endsWith(ENDS[kind])) : []
    if (made.length !== 1) throw new Error(`expected one ${kind} file in ${from}, found ${made.length}`)
    const path = join(folder, installerName(version, target, kind))
    if (kind === "deb" && debVersion(version) !== version) writeFileSync(path, withDebVersion(readFileSync(join(from, made[0]!)), version))
    else copyFileSync(join(from, made[0]!), path)
    return installer(kind, path)
  })
  const list = join(folder, "SHA256SUMS")
  writeFileSync(list, sums(existsSync(list) ? readFileSync(list, "utf8") : "", installers, (name) => existsSync(join(folder, name))))
  return { version, target, folder, installers }
}

if (import.meta.main) {
  const argv = process.argv.slice(2)
  if (argv.includes("--help") || argv.includes("-h")) {
    console.log(USAGE)
    process.exit(0)
  }
  try {
    const done = packageApp(packageOptions(argv, hostTarget()))
    for (const { path, size, sha256 } of done.installers) console.log(`${path}  ${(size / 1e6).toFixed(1)} MB  ${sha256}`)
  } catch (error) {
    // What to do about it, not where in this file it was found.
    console.error(`error: ${(error as Error).message}`)
    process.exit(1)
  }
}
