import { afterAll, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, dirname, join } from "node:path"

import { installer, type Kind, ROOT, type Target } from "../../scripts/installers"
import { check, debProblems, leftOfAppImage, type Machine, missingLibraries, screen } from "./check"
import { type Deb, debVersion, readAr, readControl, readDeb, readTar, unpack, withDebVersion } from "./deb"
import { entryProblems, readEntry } from "./desktop_entry"
import { ar, debBytes, type DebOptions, PATHS, tar, tarred } from "./making"
import { type Elf, elfProblems, parseElf } from "./programs"

const folder = mkdtempSync(join(tmpdir(), "h7-linux-"))
afterAll(() => rmSync(folder, { recursive: true, force: true }))

const X64 = "x86_64-unknown-linux-gnu"

const deb = () => readDeb(debBytes())

test("a .deb is read without dpkg and its files are unpacked", () => {
  const read = deb()
  expect(read.control.Package).toBe("h7-desktop")
  expect(read.control.Description).toBe("A window for your Claude Code threads\nIt follows them live.\n.\nClaude Code is not part of it.")
  expect(read.others).toEqual(["md5sums"])
  expect(read.files.filter(({ type }) => type === "file").map(({ path }) => path)).toEqual(PATHS)
  unpack(read.files, folder)
  expect(readFileSync(join(folder, "usr/lib/h7-desktop/h7-server"), "utf8")).toBe("this is usr/lib/h7-desktop/h7-server")
  // Windows has no such permission.
  if (process.platform !== "win32") expect(statSync(join(folder, "usr/lib/h7-desktop/h7-server")).mode & 0o777).toBe(0o755)
})

test("a tar file's long names are read, and one that leads out is not unpacked", () => {
  const long = `usr/${"a".repeat(120)}/b`
  expect(readTar(tar(tarred(long, { data: "b" }), tarred("./c", { data: "c" }))).map(({ path }) => path)).toEqual([long, "c"])
  for (const path of ["../out", "usr/../../out", "/etc/out"]) {
    expect(() => unpack(readTar(tar(tarred(path, { data: "x" }))), folder), path).toThrow("leads out")
  }
})

test("who owns an entry and what it is are read", () => {
  const [mine, link, device] = readTar(tar(tarred("a", { uid: 7, gid: 8 }), tarred("b", { kind: "2" }), tarred("c", { kind: "3" })))
  expect(mine).toMatchObject({ uid: 7, gid: 8, type: "file" })
  expect([link!.type, device!.type]).toEqual(["other", "other"])
})

// Not defined elsewhere rather than skipped: CI takes a skipped test for a
// failure. Linux, where the .deb is packed so, always has it.
if (process.platform === "linux" || Bun.which("xz")) {
  test("a .deb packed with xz is read", () => {
    const xz = (bytes: Uint8Array<ArrayBuffer>) => Bun.spawnSync(["xz", "-c"], { stdin: bytes }).stdout
    expect(readDeb(debBytes({ pack: [".xz", xz] }))).toEqual(deb())
  })
}

test("only the version of a .deb is written anew", () => {
  expect(debVersion("1.2.3")).toBe("1.2.3")
  expect(debVersion("1.2.3-rc.1-x")).toBe("1.2.3~rc.1-x")
  const before = debBytes({ version: "1.2.3-rc.1" })
  const after = withDebVersion(before, "1.2.3-rc.1")
  const [old, now] = [readDeb(before), readDeb(after)]
  expect(now.control).toEqual({ ...old.control, Version: "1.2.3~rc.1" })
  expect({ ...now, control: 0 }).toEqual({ ...old, control: 0 })
  expect(debProblems(now, "1.2.3-rc.1", X64)).toEqual([])
  expect(debProblems(old, "1.2.3-rc.1", X64)).toEqual(["Version is 1.2.3-rc.1, not 1.2.3~rc.1"])
  // dpkg refuses an entry whose sum is wrong.
  const head = Buffer.from(Bun.gunzipSync(readAr(after).get("control.tar.gz") as Uint8Array<ArrayBuffer>)).subarray(0, 512)
  const sum = Number.parseInt(head.toString("latin1", 148, 154), 8)
  head.fill(" ", 148, 156)
  expect(head.reduce((all, byte) => all + byte, 0)).toBe(sum)
  expect(() => withDebVersion(before, "1.2.4-rc.1")).toThrow("does not say Version: 1.2.4-rc.1")
})

test("broken archives are said to be", () => {
  expect(() => readAr(Buffer.from("PK\x03\x04 not one"))).toThrow("not an ar archive")
  expect(() => readAr(debBytes().subarray(0, 300))).toThrow("broken")
  expect(() => readTar(tarred("a", { data: "x".repeat(600) }).subarray(0, 700))).toThrow("broken")
  expect(() => readDeb(ar({ "debian-binary": Buffer.from("2.0\n") }))).toThrow("no control.tar")
  expect(() => readControl("no field")).toThrow("not a line")
})

test("a right package has no problems", () => {
  expect(debProblems(deb(), "1.2.3", X64)).toEqual([])
})

test("what is wrong with a package is said", () => {
  const wrong = (change: (deb: Deb) => void, version = "1.2.3") => {
    const read = deb()
    change(read)
    return debProblems(read, version, X64)
  }
  const file = (read: Deb, path: string) => read.files.find((one) => one.path === path)!
  expect(wrong(() => {}, "1.2.4")).toEqual(["Version is 1.2.3, not 1.2.4"])
  expect(debProblems(deb(), "1.2.3", "aarch64-unknown-linux-gnu")).toEqual(["Architecture is amd64, not arm64"])
  expect(wrong((read) => (read.control.Depends = "libc6 (>= 2.28), libwebkit2gtk-4.1-0, libgtk-3-0"))).toEqual([
    "it does not depend on libc6 (>= 2.35)",
    "it does not depend on libwebkit2gtk-4.1-0 (>= 2.40)",
  ])
  expect(wrong((read) => (read.control.Description = "Short\n(none)"))).toEqual(["Description needs a short and a long text"])
  for (const name of ["postinst", "prerm", "preinst", "conffiles"]) {
    expect(wrong((read) => read.others.push(name))).toEqual([`it brings ${name}, a script or setting nobody asked for`])
  }
  for (const key of ["Package", "Maintainer"]) {
    expect(wrong((read) => delete read.control[key])[0]).toStartWith(`${key} is missing, not `)
  }
  expect(wrong((read) => (read.control.Depends = read.control.Depends!.replace(", libgtk-3-0", "")))).toEqual(["it does not depend on libgtk-3-0"])
  for (const path of PATHS.slice(0, 7)) {
    expect(wrong((read) => (read.files = read.files.filter((one) => one.path !== path)))).toEqual([`${path} is missing`])
  }
  expect(wrong((read) => (file(read, "usr/lib/h7-desktop/LICENSE.txt").type = "other"))).toEqual(["usr/lib/h7-desktop/LICENSE.txt is neither a file nor a folder"])
  expect(wrong((read) => (file(read, "usr/lib/h7-desktop/h7-server").gid = 50))).toEqual(["usr/lib/h7-desktop/h7-server belongs to 0:50, not to root"])
  for (const path of ["usr/lib/other.so", "usr/lib/h7-desktop-2/x", "usr/share/applications/other.desktop", "usr/share/doc/other", "etc/h7"]) {
    expect(wrong((read) => read.files.push({ path, type: "file", mode: 0o644, uid: 0, gid: 0, data: new Uint8Array() })), path).toEqual([`${path} is not a place of h7-desktop`])
  }
  expect(wrong((read) => (file(read, "usr/lib/h7-desktop/h7-server").mode = 0o4755))).toEqual(["usr/lib/h7-desktop/h7-server has mode 4755, not 755"])
  expect(wrong((read) => (file(read, "usr/lib/h7-desktop/h7-server").uid = 1000))).toEqual(["usr/lib/h7-desktop/h7-server belongs to 1000:0, not to root"])
  expect(wrong((read) => (file(read, "usr/lib/h7-desktop/h7-server").path = "usr/bin/h7-server"))).toEqual([
    "usr/lib/h7-desktop/h7-server is missing",
    "usr/bin/h7-server has mode 755, not 644",
    "usr/bin/h7-server is not a place of h7-desktop",
  ])
  expect(wrong((read) => (read.files = read.files.filter(({ path }) => !path.endsWith(".png"))))).toEqual(["there is no icon"])
})

test("the .deb shares no path with the terminal H7's, so both can be installed", () => {
  const script = readFileSync(join(ROOT, ".github", "scripts", "packages.py"), "utf8")
  const theirs = [...script.matchAll(/"\.\/(usr\/[^"{}]+)"/g)].map((match) => match[1]!)
  expect(theirs).toContain("usr/bin/h7-server")
  expect(PATHS.filter((path) => theirs.includes(path))).toEqual([])
})

const TEMPLATE = readFileSync(join(import.meta.dir, "h7-desktop.desktop"), "utf8").replaceAll("\r\n", "\n")
/** What tauri fills in (its freedesktop/mod.rs). */
const ENTRY = TEMPLATE.replace("{{comment}}", "A window").replace("{{exec_arg}}", "").replace("{{categories}}", "Development;").replaceAll(/\{\{(exec|icon)\}\}/g, "h7-desktop")

test("the menu entry H7 ships is right", () => {
  expect(entryProblems(ENTRY)).toEqual([])
  expect(readEntry(`${ENTRY}[Desktop Action x]\nName=Other\n`).Name).toBe("H7")
})

test("what is wrong with a menu entry is said", () => {
  expect(entryProblems(TEMPLATE)).toContain("desktop file: tauri left a {{placeholder}} in it")
  expect(entryProblems(ENTRY.replace("Name=H7", "Name=h7-desktop"))).toEqual(["desktop file: Name is h7-desktop, not H7"])
  for (const key of ["Type", "Name", "Exec", "Icon", "StartupWMClass", "Terminal", "Categories", "Comment"]) {
    const without = ENTRY.replace(new RegExp(`^${key}=.*\\n`, "m"), "")
    expect(entryProblems(without)).toEqual([expect.stringContaining(`desktop file: ${key} is missing`)])
  }
  expect(() => readEntry("Name=H7\n")).toThrow("starts with [Desktop Entry]")
  expect(() => readEntry(`${ENTRY}Name=H7\n`)).toThrow("Name twice")
})

const READELF = `ELF Header:
  Machine:                           Advanced Micro Devices X86-64
      [Requesting program interpreter: /lib64/ld-linux-x86-64.so.2]
 0x0000000000000001 (NEEDED)             Shared library: [libgtk-3.so.0]
 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]
 0x000000000000001d (RUNPATH)            Library runpath: [$ORIGIN/../lib:/build/lib]
Version symbols section '.gnu.version' contains 3 entries:
  000:   0 (*local*)       2 (GLIBC_2.34)
Version definition section '.gnu.version_d' contains 1 entry:
  0x0000: Rev: 1  Flags: BASE  Index: 1  Cnt: 1  Name: GLIBC_2.99
Version needs section '.gnu.version_r' contains 2 entries:
  000000: Version: 1  File: libc.so.6  Cnt: 3
  0x0010:   Name: GLIBC_2.4  Flags: none  Version: 4
  0x0020:   Name: GLIBC_2.35  Flags: none  Version: 3
  0x0030:   Name: GLIBC_2.9  Flags: none  Version: 2
`

test("readelf's words say what a program needs", () => {
  expect(parseElf("app", READELF)).toEqual({
    path: "app",
    machine: "Advanced Micro Devices X86-64",
    interpreter: "/lib64/ld-linux-x86-64.so.2",
    needs: ["libgtk-3.so.0", "libc.so.6"],
    runpath: ["$ORIGIN/../lib", "/build/lib"],
    glibc: "2.35",
  })
  expect(parseElf("app", READELF.replace("(RUNPATH)            Library runpath:", "(RPATH)              Library rpath:")).runpath).toEqual(["$ORIGIN/../lib", "/build/lib"])
  expect(() => parseElf("app", "nothing")).toThrow("which processor")
})

test("a program that other systems cannot start is refused", () => {
  const good: Elf = { path: "app", machine: "Advanced Micro Devices X86-64", interpreter: "/lib64/ld-linux-x86-64.so.2", needs: [], runpath: ["$ORIGIN/../lib"], glibc: "2.35" }
  expect(elfProblems(good, X64)).toEqual([])
  expect(elfProblems({ ...good, interpreter: undefined, glibc: undefined }, X64)).toEqual([])
  const arm = { ...good, machine: "AArch64", interpreter: "/lib/ld-linux-aarch64.so.1" }
  expect(elfProblems(arm, "aarch64-unknown-linux-gnu")).toEqual([])
  expect(elfProblems({ ...arm, interpreter: "/lib64/ld-linux-aarch64.so.1" }, "aarch64-unknown-linux-gnu")).toHaveLength(1)
  // As the devbox, a NixOS, builds it.
  const nix = elfProblems({ ...good, interpreter: "/nix/store/abc-glibc-2.40/lib/ld-linux-x86-64.so.2", runpath: ["/nix/store/abc/lib"], glibc: "2.39" }, X64)
  expect(nix).toHaveLength(3)
  expect(nix.join()).toMatch(/Ubuntu 22.04.*\/nix\/store\/abc\/lib.*glibc 2.39, newer than 2.35/)
  expect(elfProblems(good, "aarch64-unknown-linux-gnu").join()).toContain("not AArch64")
})

test("an image must bring what not every desktop has", () => {
  const elfs = [
    { path: "usr/bin/h7-desktop", needs: ["libc.so.6", "libgtk-3.so.0", "libodd.so.1"] },
    { path: "usr/lib/libgtk-3.so.0", needs: ["libodd.so.1", "libX11.so.6"] },
  ]
  expect(missingLibraries(elfs, new Set(["libgtk-3.so.0"]))).toEqual(["usr/bin/h7-desktop needs libodd.so.1, which is not in the image"])
})

test("what an AppImage leaves in the server's environment is found", () => {
  const root = "/tmp/.mount_h7-desAbC"
  const env = new Map([
    ["PATH", `/usr/bin:${root}/usr/bin/`],
    ["GTK_EXE_PREFIX", `${root}//usr`],
    ["OWD", "/home/me"],
    ["HOME", "/home/me"],
    ["NEAR", `${root}d/usr`],
  ])
  expect(leftOfAppImage(env, root)).toEqual(["PATH", "GTK_EXE_PREFIX", "OWD"])
  expect(leftOfAppImage(new Map([["PATH", "/usr/bin"]]), root)).toEqual([])
  // Without the image's own folders the current one can still be left.
  const empty = new Map([["LD_LIBRARY_PATH", "/opt/mine:"], ["PYTHONPATH", ""], ["PERLLIB", ":/a"], ["PATH", "/a::/b"], ["MANPATH", "/a::/b"]])
  expect(leftOfAppImage(empty, root)).toEqual(["LD_LIBRARY_PATH", "PYTHONPATH", "PERLLIB", "PATH"])
})

test("the app gets a screen of its own, else the user's, else none", () => {
  expect(screen({ DISPLAY: ":0" }, true)).toEqual(["xvfb-run", "-a"])
  expect(screen({ WAYLAND_DISPLAY: "wayland-0" }, false)).toEqual([])
  expect(screen({ DISPLAY: "" }, false)).toBeUndefined()
})

/** What an installer, or the system it is tried on, may have wrong. */
interface Faults {
  deb?: DebOptions
  /** What readelf says of a program, by its name. */
  elf?: Record<string, Partial<Elf>>
  /** What the server says to --version. */
  says?: string
  env?: Record<string, string>
  has?: string[]
  host?: Target
  /** The server ends with the window. */
  dies?: boolean
  /** What the server's environment has besides the user's. */
  leaks?: Record<string, string>
  staysMounted?: boolean
  /** This is not in the image. */
  without?: string
  /** The file does not start as an AppImage does. */
  noImage?: boolean
  fuse?: boolean
}

const ELF = "\x7fELF"
const IMAGE = "/tmp/.mount_h7-desAbC"

/** Runs the check on one file, on a Linux in memory; what it said and started. */
async function checked(kind: Kind, faults: Faults = {}) {
  const out = mkdtempSync(join(folder, "out-"))
  const path = join(out, `h7.${kind}`)
  const programs = kind === "deb" ? ["usr/lib/h7-desktop/h7-desktop", "usr/lib/h7-desktop/h7-server"] : ["usr/bin/h7-desktop", "usr/bin/h7-server"]
  const contents: Record<string, string> = { ...Object.fromEntries(programs.map((name) => [name, ELF])), "usr/share/applications/h7-desktop.desktop": ENTRY }
  if (kind === "deb") writeFileSync(path, debBytes({ data: contents, ...faults.deb }))
  else writeFileSync(path, `${ELF}\x02\x01\x01\x00${faults.noImage ? "no" : "AI\x02"}`, { encoding: "latin1", mode: 0o755 })
  const started: { app: string; before?: string[]; env?: Record<string, string | undefined> }[] = []
  let mounted = false
  const said: string[] = []
  const machine: Machine = {
    host: faults.host ?? X64,
    env: faults.env ?? { CI: "true" },
    has: (command) => (faults.has ?? ["xvfb-run"]).includes(command),
    fuse: faults.fuse ?? true,
    patience: 50,
    run(command, args, { cwd } = {}) {
      if (args[0] === "--version") return faults.says ?? "h7-server 1.2.3"
      if (args[0] !== "--appimage-extract") throw new Error(`the check ran ${command} ${args.join(" ")}`)
      const files: Record<string, string> = {
        ...contents, AppRun: "", "h7-desktop.desktop": ENTRY, "h7-desktop.png": "", ".DirIcon": "",
        "usr/lib/h7-desktop/LICENSE.txt": "", "usr/lib/h7-desktop/THIRD-PARTY.txt": "", "usr/lib/libgtk-3.so.0": ELF, "usr/share/doc/libgtk-3-0/copyright": "",
      }
      for (const [name, text] of Object.entries(files)) {
        if (name === faults.without) continue
        const at = join(cwd!, "squashfs-root", name)
        mkdirSync(dirname(at), { recursive: true })
        writeFileSync(at, text, "latin1")
      }
      return ""
    },
    elf: (file) => ({
      path: file, machine: "Advanced Micro Devices X86-64", interpreter: "/lib64/ld-linux-x86-64.so.2",
      needs: basename(file) === "h7-desktop" ? ["libc.so.6", "libgtk-3.so.0"] : ["libc.so.6"], runpath: [], glibc: "2.34", ...faults.elf?.[basename(file)],
    }),
    async tryApp(app, { before, env, meanwhile }) {
      started.push({ app, before, env })
      mounted = true
      await meanwhile?.("/home", {})
      mounted = faults.staysMounted ?? false
      return "smoke: ok"
    },
    answers: async () => !faults.dies,
    serverOf: () => ({ pid: 1, program: `${IMAGE}/usr/bin/h7-server`, env: new Map(Object.entries({ PATH: "/usr/bin", ...faults.leaks })) }),
    mounts: () => (mounted ? `h7 ${IMAGE} fuse ro 0 0\n` : ""),
  }
  await check({ version: "1.2.3", target: X64, folder: out, installers: [installer(kind, path)] }, (line) => said.push(line), machine)
  return { said: said.join("\n"), started, path }
}

test("a good .deb and a good AppImage pass, and are started", async () => {
  const deb = await checked("deb")
  expect(deb.started).toHaveLength(1)
  expect(deb.started[0]).toMatchObject({ app: expect.stringMatching(/usr[\\/]bin[\\/]h7-desktop$/), before: ["xvfb-run", "-a"] })
  expect(deb.said).toContain("it runs, with the server beside it: smoke: ok")
  // Unpacked for the check only.
  expect(existsSync(deb.started[0]!.app)).toBe(false)

  const image = await checked("appimage")
  expect(image.started).toEqual([{ app: image.path, before: ["xvfb-run", "-a"], env: {} }])
  expect(image.said).toContain("the image stays for it")
  expect((await checked("appimage", { fuse: false })).started[0]!.env).toEqual({ APPIMAGE_EXTRACT_AND_RUN: "1" })
})

const wrong: [string, Kind, Faults, string][] = [
  ["another version", "deb", { deb: { version: "1.2.2" } }, "Version is 1.2.2, not 1.2.3"],
  ["a file in a strange place", "deb", { deb: { data: {}, more: [tarred("etc/h7")] } }, "etc/h7 is not a place"],
  ["a wrong menu entry", "deb", { deb: { data: { "usr/share/applications/h7-desktop.desktop": ENTRY.replace("Name=H7", "Name=x") } } }, "Name is x, not H7"],
  ["a program for new systems only", "deb", { elf: { "h7-server": { glibc: "2.39" } } }, "needs glibc 2.39"],
  ["a file that is no program", "deb", { deb: { data: { "usr/share/applications/h7-desktop.desktop": ENTRY, "usr/lib/h7-desktop/h7-desktop": ELF } } }, "are not both programs"],
  ["a library no package brings", "deb", { elf: { "h7-desktop": { needs: ["libodd.so.1"] } } }, "needs libodd.so.1, which no package"],
  ["a server of another version", "deb", { says: "h7-server 1.2.2" }, 'says "h7-server 1.2.2"'],
  ["a server that ends with the window", "deb", { dies: true }, "after the window closed"],
  ["no screen in CI", "deb", { has: [] }, "was not started: there is no screen"],
  ["another start", "appimage", { noImage: true }, "is not an AppImage"],
  ["a loader of the machine that built it", "appimage", { elf: { "h7.appimage": { interpreter: "/nix/ld.so" } } }, "is started by /nix/ld.so"],
  ["no server", "appimage", { without: "usr/bin/h7-server" }, "usr/bin/h7-server is missing"],
  ["a program for new systems only", "appimage", { elf: { "libgtk-3.so.0": { glibc: "2.39" } } }, "needs glibc 2.39"],
  ["not every library it needs", "appimage", { without: "usr/lib/libgtk-3.so.0" }, "libgtk-3.so.0, which is not in the image"],
  ["no licences of the libraries", "appimage", { without: "usr/share/doc/libgtk-3-0/copyright" }, "the licences of the libraries in it are missing"],
  ["a server of another version", "appimage", { says: "h7-server 1.2.3+testkit" }, "+testkit"],
  ["a server that ends with the window", "appimage", { dies: true }, "after the window closed"],
  ["its own folders in the server's environment", "appimage", { leaks: { PYTHONHOME: `${IMAGE}/usr/` } }, "the AppImage's own PYTHONHOME"],
  ["a mount that stays", "appimage", { staysMounted: true }, "is still mounted"],
]
for (const [what, kind, faults, message] of wrong) {
  test(`${kind === "deb" ? "a .deb" : "an AppImage"} with ${what} does not pass`, async () => {
    await expect(checked(kind, faults)).rejects.toThrow(message)
  })
}

test("a file that cannot be started here is said to be, and is an error in CI", async () => {
  const laptop = await checked("deb", { env: {}, has: [] })
  expect(laptop.started).toEqual([])
  expect(laptop.said).toContain("NOT STARTED: there is no screen")
  const arm = "aarch64-unknown-linux-gnu"
  expect((await checked("appimage", { env: {}, host: arm })).said).toContain("NOT UNPACKED")
  await expect(checked("deb", { host: arm })).rejects.toThrow(`this machine cannot run ${X64}`)
})
