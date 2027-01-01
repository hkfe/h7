// Tries the Linux installers without installing them: what is in the .deb
// and the AppImage, whether another system can run it, and then the app
// itself, on a home and a screen of its own.

import { accessSync, constants, existsSync, lstatSync, mkdirSync, mkdtempSync, openSync, readdirSync, readFileSync, readlinkSync, readSync, rmSync, closeSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, join } from "node:path"

import { GLIBC_FLOOR, hostTarget, type Installer, type Packaged, type Target } from "../../scripts/installers"
import { answers } from "../../scripts/server"
import { type Env, tryApp } from "../../scripts/try_app"
import { compareVersions } from "../../scripts/version"
import { checkServer, filesIn, must, mustAnswer, output, type Run } from "../shared"
import { type Deb, debVersion, readDeb, unpack } from "./deb"
import { entryProblems } from "./desktop_entry"
import { type Elf, elfProblems, isElf, readElf } from "./programs"

/** What the check does on this system and reads from it. A test puts another
 * one in its place, so the check itself runs anywhere. */
export interface Machine {
  host: Target
  env: Env
  run: Run
  has(command: string): boolean
  elf(path: string): Elf
  tryApp: typeof tryApp
  answers: typeof answers
  serverOf: typeof serverOf
  /** Whether a FUSE image can be mounted here; without it an AppImage unpacks itself first. */
  fuse: boolean
  /** What is mounted, as /proc/mounts lists it. */
  mounts(): string
  /** How long to wait for something that takes a moment, in ms. */
  patience: number
}

const thisMachine = (): Machine => ({
  host: hostTarget(),
  env: process.env,
  run: output,
  has: (command) => Bun.which(command) !== null,
  elf: readElf,
  tryApp,
  answers,
  serverOf,
  fuse: hasFuse(),
  mounts: () => readFileSync("/proc/mounts", "utf8"),
  patience: 20_000,
})

/** In the .deb. Not in usr/bin: the terminal H7's package has an h7-server there. */
const PROGRAMS = ["usr/lib/h7-desktop/h7-desktop", "usr/lib/h7-desktop/h7-server"]
/** Starts the app: a script in the .deb, the program itself in the AppImage. */
const LAUNCHER = "usr/bin/h7-desktop"
const IMAGE_PROGRAMS = [LAUNCHER, "usr/bin/h7-server"]
const ENTRY = "usr/share/applications/h7-desktop.desktop"
const LICENCES = ["usr/lib/h7-desktop/LICENSE.txt", "usr/lib/h7-desktop/THIRD-PARTY.txt"]

/** The page's regular expressions look behind (`(?<!`), which WebKitGTK reads
 * since 2.40. Ubuntu 22.04 came with an older one; its updates have a newer. */
const WEBKIT_FLOOR = "2.40"

/** The libraries that the packages the .deb depends on bring: libc6,
 * libwebkit2gtk-4.1-0 and libgtk-3-0, with those they depend on. */
const DEB_LIBRARIES = new Set([
  ...["libc.so.6", "libm.so.6", "libdl.so.2", "libpthread.so.0", "librt.so.1", "ld-linux-x86-64.so.2", "ld-linux-aarch64.so.1", "libgcc_s.so.1", "libstdc++.so.6"],
  ...["libwebkit2gtk-4.1.so.0", "libjavascriptcoregtk-4.1.so.0", "libsoup-3.0.so.0"],
  ...["libgtk-3.so.0", "libgdk-3.so.0", "libgdk_pixbuf-2.0.so.0", "libcairo.so.2", "libcairo-gobject.so.2", "libpango-1.0.so.0", "libpangocairo-1.0.so.0", "libatk-1.0.so.0"],
  ...["libglib-2.0.so.0", "libgobject-2.0.so.0", "libgio-2.0.so.0", "libgmodule-2.0.so.0", "libdbus-1.so.3"],
])

/** What is wrong with the .deb as a package; its programs are looked at once unpacked. */
export function debProblems({ control, others, files }: Deb, version: string, target: Target): string[] {
  const problems: string[] = []
  const wanted: Record<string, string> = {
    Package: "h7-desktop",
    Version: debVersion(version),
    Architecture: target.startsWith("aarch64-") ? "arm64" : "amd64",
    Maintainer: "hkfe",
  }
  for (const [key, value] of Object.entries(wanted)) {
    if (control[key] !== value) problems.push(`${key} is ${control[key] ?? "missing"}, not ${value}`)
  }
  const depends = (control.Depends ?? "").split(",").map((one) => one.trim())
  for (const one of [`libc6 (>= ${GLIBC_FLOOR})`, `libwebkit2gtk-4.1-0 (>= ${WEBKIT_FLOOR})`, "libgtk-3-0"]) {
    if (!depends.some((name) => name === one || name.startsWith(`${one} (`))) problems.push(`it does not depend on ${one}`)
  }
  const [short, ...long] = (control.Description ?? "").split("\n")
  if (!short || long.length === 0 || long.join() === "(none)") problems.push("Description needs a short and a long text")
  // They would run as root, and nothing here needs that.
  for (const name of others) if (name !== "md5sums") problems.push(`it brings ${name}, a script or setting nobody asked for`)

  const paths = files.map(({ path }) => path)
  for (const path of [LAUNCHER, ...PROGRAMS, ENTRY, ...LICENCES, "usr/share/doc/h7-desktop/copyright"]) {
    if (!paths.includes(path)) problems.push(`${path} is missing`)
  }
  if (!paths.some((path) => /^usr\/share\/icons\/hicolor\/[^/]+\/apps\/h7-desktop\.png$/.test(path))) problems.push("there is no icon")
  for (const { path, type, mode, uid, gid } of files) {
    if (type === "other") problems.push(`${path} is neither a file nor a folder`)
    if (uid !== 0 || gid !== 0) problems.push(`${path} belongs to ${uid}:${gid}, not to root`)
    // Neither setuid, nor writable by others, nor closed to them.
    const right = type === "folder" || path === LAUNCHER || PROGRAMS.includes(path) ? 0o755 : 0o644
    if (mode !== right) problems.push(`${path} has mode ${mode.toString(8)}, not ${right.toString(8)}`)
    if (!ownPath(path, type === "folder")) problems.push(`${path} is not a place of h7-desktop`)
  }
  return problems
}

/** Whether H7 may put `path` on a system: its own names in the shared folders, no more. */
function ownPath(path: string, folder: boolean): boolean {
  if (path === LAUNCHER || path === ENTRY) return true
  if (/^usr\/(lib|share\/doc)\/h7-desktop(\/|$)/.test(path)) return true
  if (/^usr\/share\/icons\/hicolor\/\d+x\d+(@2)?\/apps\/h7-desktop\.png$/.test(path)) return true
  return folder && /^usr(\/bin|\/lib|\/share(\/(applications|doc|icons(\/hicolor(\/\d+x\d+(@2)?(\/apps)?)?)?))?)?$/.test(path)
}

function elfsIn(folder: string, machine: Machine): Elf[] {
  return filesIn(folder)
    .filter((path) => lstatSync(join(folder, path)).isFile() && isElf(join(folder, path)))
    .map((path) => ({ ...machine.elf(join(folder, path)), path }))
}

/** The newest glibc any of `elfs` needs. */
const newest = (elfs: Elf[]) => elfs.map(({ glibc }) => glibc).filter((v) => v !== undefined).sort(compareVersions).at(-1)

/** Has the desktop's own checker read the file too, where there is one. */
function checkEntry(path: string, machine: Machine): void {
  must(entryProblems(readFileSync(path, "utf8")), basename(path))
  if (machine.has("desktop-file-validate")) machine.run("desktop-file-validate", ["--no-hints", path])
}

/** What puts the app on a screen: one of its own, else the user's. None: it cannot start here. */
export function screen(env: Env, hasXvfb: boolean): string[] | undefined {
  if (hasXvfb) return ["xvfb-run", "-a"]
  return env.DISPLAY || env.WAYLAND_DISPLAY ? [] : undefined
}

/** The running h7-server of `home`: its process, its program and its environment. */
function serverOf(home: string): { pid: number; program: string; env: Map<string, string> } {
  for (const name of readdirSync("/proc").filter((name) => /^\d+$/.test(name))) {
    try {
      const program = readlinkSync(`/proc/${name}/exe`)
      if (!/\/h7-server( \(deleted\))?$/.test(program)) continue
      const vars = readFileSync(`/proc/${name}/environ`, "utf8").split("\0").filter((one) => one.includes("="))
      const env = new Map(vars.map((one): [string, string] => [one.slice(0, one.indexOf("=")), one.slice(one.indexOf("=") + 1)]))
      if (env.get("H7_HOME") === home) return { pid: Number(name), program, env }
    } catch {
      // Another user's, or gone by now.
    }
  }
  throw new Error(`no h7-server runs for ${home}`)
}

/** Lists of folders to load code from, where an empty part is the current folder. */
const CODE_PATHS = ["LD_LIBRARY_PATH", "PATH", "PERLLIB", "PYTHONPATH"]

/** The variables that still speak of the AppImage at `root`, or load code
 * from the current folder, which AppRun leaves in a list that was not set:
 * claude, and all it runs, would get them too, in a folder nobody trusts yet. */
export function leftOfAppImage(env: ReadonlyMap<string, string>, root: string): string[] {
  const own = ["APPDIR", "APPIMAGE", "ARGV0", "OWD"]
  const left = ([name, value]: [string, string]) =>
    own.includes(name) || value.split(":").some((part) => part === root || part.startsWith(`${root}/`) || (part === "" && CODE_PATHS.includes(name)))
  return [...env].filter(left).map(([name]) => name)
}

/** Starts the app and says how it went, or why it was not started. */
async function start(app: string, version: string, target: Target, say: (line: string) => void, machine: Machine, more: { env?: Record<string, string>; meanwhile?: (home: string) => Promise<void> } = {}): Promise<void> {
  const before = screen(machine.env, machine.has("xvfb-run"))
  const why = target !== machine.host ? `this machine cannot run ${target}` : before ? undefined : "there is no screen, and no xvfb-run"
  if (why) {
    // CI is there to start it.
    if (machine.env.CI) throw new Error(`${app} was not started: ${why}`)
    say(`NOT STARTED: ${why}`)
    return
  }
  const smoke = await machine.tryApp(app, { version, before, ...more })
  say(`it runs, with the server beside it: ${smoke}`)
}

async function checkDeb({ path }: Installer, version: string, target: Target, temp: string, say: (line: string) => void, machine: Machine): Promise<void> {
  const deb = readDeb(readFileSync(path))
  must(debProblems(deb, version, target), path)
  const root = join(temp, "deb")
  unpack(deb.files, root)
  checkEntry(join(root, ENTRY), machine)
  const elfs = elfsIn(root, machine)
  must(elfs.flatMap((elf) => elfProblems(elf, target)), path)
  const programs = elfs.filter((elf) => PROGRAMS.includes(elf.path))
  if (programs.length !== 2) throw new Error(`${path}: ${PROGRAMS.join(" and ")} are not both programs`)
  must(programs.flatMap(({ path, needs }) => needs.filter((name) => !DEB_LIBRARIES.has(name)).map((name) => `${path} needs ${name}, which no package it depends on brings`)), path)
  say(`${path}: h7-desktop ${version}, needs glibc ${newest(elfs)}; Depends: ${deb.control.Depends}`)
  if (target === machine.host) checkServer(join(root, PROGRAMS[1]!), version, machine.run)
  await start(join(root, LAUNCHER), version, target, say, machine, { meanwhile: (home) => mustAnswer(home, "the window closed", machine.answers) })
}

/** Libraries an AppImage leaves to the system: its glibc and C++, and what
 * must fit the screen, the graphics card and the fonts. Every desktop has
 * them (the AppImage project's excludelist). */
const SYSTEM_LIBRARIES = new Set([
  ...["ld-linux-x86-64.so.2", "ld-linux-aarch64.so.1", "libc.so.6", "libm.so.6", "libdl.so.2", "libpthread.so.0", "librt.so.1", "libresolv.so.2", "libutil.so.1"],
  ...["libgcc_s.so.1", "libstdc++.so.6", "libz.so.1", "libexpat.so.1", "libcom_err.so.2", "libgpg-error.so.0", "libuuid.so.1", "libgmp.so.10"],
  ...["libX11.so.6", "libX11-xcb.so.1", "libxcb.so.1", "libEGL.so.1", "libGL.so.1", "libGLX.so.0", "libGLdispatch.so.0", "libOpenGL.so.0", "libgbm.so.1", "libdrm.so.2", "libwayland-client.so.0"],
  ...["libfontconfig.so.1", "libfreetype.so.6", "libharfbuzz.so.0", "libfribidi.so.0"],
])

/** Libraries that something in the image needs, and neither it nor every desktop has. */
export function missingLibraries(elfs: Pick<Elf, "path" | "needs">[], inside: ReadonlySet<string>): string[] {
  const missing = new Map<string, string>()
  for (const { path, needs } of elfs) for (const name of needs) if (!inside.has(name) && !SYSTEM_LIBRARIES.has(name) && !missing.has(name)) missing.set(name, path)
  return [...missing].map(([name, path]) => `${path} needs ${name}, which is not in the image`)
}

function hasFuse(): boolean {
  try {
    accessSync("/dev/fuse", constants.R_OK | constants.W_OK)
    return Boolean(Bun.which("fusermount3") ?? Bun.which("fusermount"))
  } catch {
    return false
  }
}

async function checkAppImage({ path }: Installer, version: string, target: Target, temp: string, say: (line: string) => void, machine: Machine): Promise<void> {
  // What tells a type 2 AppImage from another program.
  const head = Buffer.alloc(11)
  const file = openSync(path, "r")
  readSync(file, head)
  closeSync(file)
  if (head.toString("latin1", 0, 4) !== "\x7fELF" || head.toString("latin1", 8) !== "AI\x02") throw new Error(`${path} is not an AppImage`)
  accessSync(path, constants.X_OK)
  must(elfProblems({ ...machine.elf(path), path: basename(path) }, target), path)
  if (target !== machine.host) {
    say(`NOT UNPACKED: this machine cannot run ${path}`)
    return
  }

  mkdirSync(join(temp, "appimage"))
  machine.run(path, ["--appimage-extract"], { cwd: join(temp, "appimage") })
  const root = join(temp, "appimage", "squashfs-root")
  for (const name of ["AppRun", "h7-desktop.desktop", "h7-desktop.png", ".DirIcon", ...IMAGE_PROGRAMS, ...LICENCES]) {
    if (!existsSync(join(root, name))) throw new Error(`${path}: ${name} is missing`)
  }
  checkEntry(join(root, "h7-desktop.desktop"), machine)
  const elfs = elfsIn(root, machine)
  const inside = new Set(filesIn(root).map((name) => basename(name)))
  must([...elfs.flatMap((elf) => elfProblems(elf, target)), ...missingLibraries(elfs, inside)], path)
  // They are other people's, and most of them ask to be named.
  const doc = join(root, "usr/share/doc")
  const texts = existsSync(doc) ? filesIn(doc).filter((name) => basename(name) === "copyright") : []
  if (texts.length === 0) throw new Error(`${path}: the licences of the libraries in it are missing`)
  say(`${path}: H7 ${version} with ${elfs.length - IMAGE_PROGRAMS.length} libraries and tools, needs glibc ${newest(elfs)}`)
  checkServer(join(root, IMAGE_PROGRAMS[1]!), version, machine.run)

  const mounted = machine.fuse
  let image = ""
  await start(path, version, target, say, machine, {
    env: mounted ? {} : { APPIMAGE_EXTRACT_AND_RUN: "1" },
    meanwhile: async (home) => {
      // The window has closed by now; its server must live on.
      await mustAnswer(home, "the window closed", machine.answers)
      const { pid, program, env } = machine.serverOf(home)
      image = program.replace(/\/usr\/bin\/h7-server( \(deleted\))?$/, "")
      const left = leftOfAppImage(env, image)
      if (left.length > 0) throw new Error(`the server got the AppImage's own ${left.join(", ")} (src-tauri/src/start.rs, leave_appimage)`)
      if (mounted) machine.elf(`/proc/${pid}/exe`)
      say(mounted ? "the window closed: its server answers, and the image stays for it" : "the window closed: its server answers. NOT TRIED: the mounted image, as there is no FUSE here")
    },
  })
  if (mounted && image) await gone(image, machine)
}

/** Waits until the AppImage let go of its folder: the server was the last to hold it. */
async function gone(image: string, machine: Machine): Promise<void> {
  const until = Date.now() + machine.patience
  while (machine.mounts().includes(` ${image} `)) {
    if (Date.now() > until) throw new Error(`${image} is still mounted after the server stopped`)
    await Bun.sleep(100)
  }
}

export async function check({ version, target, installers }: Packaged, say: (line: string) => void, machine: Machine = thisMachine()): Promise<void> {
  // An AppImage needs room, and a folder that programs may run from.
  const temp = mkdtempSync(join(tmpdir(), "h7-linux-"))
  try {
    for (const one of installers) await (one.kind === "deb" ? checkDeb : checkAppImage)(one, version, target, temp, say, machine)
  } finally {
    rmSync(temp, { recursive: true, force: true })
  }
}
