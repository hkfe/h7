import { afterEach, describe, expect, test } from "bun:test"
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, dirname, join } from "node:path"

import { DESKTOP, installer, type Target } from "../../scripts/installers"
import { check, imageProblems, processesOf } from "./check"
import { cpuOf, fileProblems, foreignLibraries, MINIMUM_SYSTEM, minimumSystem, plistProblems, readPlist, signature } from "./inspect"

const FILES = ["Contents/Info.plist", "Contents/MacOS/h7-desktop", "Contents/MacOS/h7-server", "Contents/Resources/LICENSE.txt", "Contents/Resources/THIRD-PARTY.txt", "Contents/Resources/icon.icns"]

const temps: string[] = []
function temp(): string {
  const dir = mkdtempSync(join(tmpdir(), "h7-macos-test-"))
  temps.push(dir)
  return dir
}
afterEach(() => {
  for (const dir of temps.splice(0)) rmSync(dir, { recursive: true, force: true })
})

describe("the configuration", () => {
  const conf = JSON.parse(readFileSync(join(DESKTOP, "src-tauri", "tauri.macos.conf.json"), "utf8"))

  test("the app asks for the oldest macOS its page runs on", () => {
    expect(conf.bundle.macOS.minimumSystemVersion).toBe(MINIMUM_SYSTEM)
  })

  test("tauri adds our Info.plist", () => {
    expect(join(DESKTOP, "src-tauri", conf.bundle.macOS.infoPlist ?? "")).toBe(join(import.meta.dir, "Info.plist"))
  })
})

test("a target's processor is named as lipo does", () => {
  expect(cpuOf("aarch64-apple-darwin")).toBe("arm64")
  expect(cpuOf("x86_64-apple-darwin")).toBe("x86_64")
})

test("the oldest system is read in both forms a program has", () => {
  const now = "a:\nLoad command 11\n      cmd LC_BUILD_VERSION\n  cmdsize 32\n platform MACOS\n    minos 12.3\n      sdk 27.3\n   ntools 1\n     tool LD\n  version 27200.0"
  expect(minimumSystem(now)).toBe("12.3")
  const before = "a:\nLoad command 9\n      cmd LC_VERSION_MIN_MACOSX\n  cmdsize 16\n  version 10.12\n      sdk 27.3"
  expect(minimumSystem(before)).toBe("10.12")
  expect(() => minimumSystem("a:")).toThrow("no minimum system")
})

test("a library that macOS does not have is found", () => {
  const otool = [
    "/tmp/My Apps/h7-server:",
    "\t/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit (compatibility version 45.0.0, current version 2775.30.113)",
    "\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0, current version 1359.40.3)",
    "\t/opt/homebrew/opt/openssl@3/lib/libssl.3.dylib (compatibility version 3.0.0, current version 3.0.0)",
    "\t@rpath/libfoo.dylib (compatibility version 0.0.0, current version 0.0.0)",
  ].join("\n")
  expect(foreignLibraries(otool)).toEqual(["/opt/homebrew/opt/openssl@3/lib/libssl.3.dylib", "@rpath/libfoo.dylib"])
})

test("how an app is signed: not, by nobody, by someone", () => {
  expect(signature("Signature=adhoc\nTeamIdentifier=not set\nSealed Resources=none")).toBe("none")
  expect(signature("H7.app: code object is not signed at all")).toBe("none")
  expect(signature("Signature=adhoc\nSealed Resources version=2 rules=13 files=3")).toBe("ad hoc")
  expect(signature("Authority=Developer ID Application: Someone (ABCDE12345)\nAuthority=Developer ID Certification Authority\nSealed Resources version=2 rules=13 files=3")).toBe("Developer ID Application: Someone (ABCDE12345)")
  expect(() => signature("what is this")).toThrow("cannot tell")
})

const words = { NSAppleEventsUsageDescription: "why" }
const right = {
  CFBundleDisplayName: "H7", CFBundleName: "H7", CFBundleIdentifier: "lol.adam.h7", CFBundlePackageType: "APPL",
  CFBundleExecutable: "h7-desktop", CFBundleIconFile: "icon.icns", CFBundleShortVersionString: "1.2.3", CFBundleVersion: "1.2.3",
  LSApplicationCategoryType: "public.app-category.developer-tools", LSMinimumSystemVersion: MINIMUM_SYSTEM, NSHighResolutionCapable: true,
  LSRequiresCarbon: true, ...words,
}

test("each wrong line of an Info.plist is named", () => {
  for (const key of Object.keys(right).filter((key) => key !== "LSRequiresCarbon")) {
    expect(plistProblems({ ...right, [key]: "x" }, "1.2.3", words)).toEqual([expect.stringContaining(`Info.plist: ${key} is "x", not `)])
  }
  expect(plistProblems(right, "1.2.3", words)).toEqual([])
  expect(plistProblems({ ...right, NSAppleEventsUsageDescription: undefined }, "1.2.4", words)).toEqual([
    'Info.plist: CFBundleShortVersionString is "1.2.3", not "1.2.4"',
    'Info.plist: CFBundleVersion is "1.2.3", not "1.2.4"',
    'Info.plist: NSAppleEventsUsageDescription is undefined, not "why"',
  ])
})

test("a missing file and a stray one are named, a signature is not", () => {
  expect(fileProblems(FILES)).toEqual([])
  expect(fileProblems([...FILES, "Contents/_CodeSignature/CodeResources", "Contents/CodeResources"])).toEqual([])
  expect(fileProblems([...FILES.filter((path) => !path.endsWith("h7-server")), "Contents/Resources/.env"])).toEqual([
    "Contents/MacOS/h7-server is missing",
    "Contents/Resources/.env should not be there",
  ])
})

// Not defined elsewhere rather than skipped: CI takes a skipped test for a failure.
// Windows lets only some users make links.
if (process.platform !== "win32") {
  test("the image shows the app and a way to Applications, and nothing else", () => {
    const dir = temp()
    expect(imageProblems(dir)[0]).toContain("shows nothing")
    mkdirSync(join(dir, "H7.app"))
    symlinkSync("/Applications", join(dir, "Applications"))
    writeFileSync(join(dir, ".VolumeIcon.icns"), "")
    expect(imageProblems(dir)).toEqual([])
    writeFileSync(join(dir, "notes"), "")
    expect(imageProblems(dir)[0]).toContain("Applications, H7.app, notes")
    rmSync(join(dir, "notes"))
    rmSync(join(dir, "Applications"))
    symlinkSync("/tmp", join(dir, "Applications"))
    expect(imageProblems(dir)[0]).toContain("does not lead to /Applications")
  })
}

test("without a .dmg there is nothing to try", async () => {
  await expect(check({ version: "1.2.3", target: "aarch64-apple-darwin", folder: "/", installers: [] }, () => {})).rejects.toThrow("no .dmg")
})

// The rest needs links and the permission to run, which Windows does not have.
if (process.platform !== "win32") {
  /** What an app, or the Mac it is tried on, may have wrong. */
  interface Faults {
    /** This is not in the app. */
    without?: string
    /** Something else the image shows. */
    shows?: string
    plist?: Record<string, unknown>
    cpu?: string
    oldest?: string
    library?: string
    closed?: boolean
    codesign?: string
    brokenSeal?: boolean
    says?: string
    host?: Target
    /** What `arch` cannot run here. */
    cannot?: string[]
    /** How many servers run from the app. */
    servers?: number
    /** The server ends when the app is replaced. */
    dies?: boolean
    /** Another server runs once the app was replaced. */
    restarts?: boolean
    /** It runs on after it was stopped. */
    stays?: boolean
  }

  /** Runs the check on a .dmg in memory, with a real folder as the opened image. */
  async function checked(faults: Faults = {}) {
    const out = temp()
    const dmg = join(out, "h7.dmg")
    writeFileSync(dmg, "")
    let app = ""
    let mounted = 0
    let copies = 0
    let pids: number[] = []
    const lines: string[] = []
    const run = (command: string, args: string[]): string => {
      const last = args.at(-1)!
      switch (basename(command)) {
        case "hdiutil": {
          if (args[0] === "detach") {
            mounted--
            for (const name of readdirSync(args[1]!)) rmSync(join(args[1]!, name), { recursive: true })
          }
          if (args[0] !== "attach") return ""
          mounted++
          for (const path of FILES.filter((path) => path !== faults.without)) {
            mkdirSync(dirname(join(last, "H7.app", path)), { recursive: true })
            writeFileSync(join(last, "H7.app", path), "")
            if (path.includes("MacOS") && !faults.closed) chmodSync(join(last, "H7.app", path), 0o755)
          }
          symlinkSync("/Applications", join(last, "Applications"))
          if (faults.shows) writeFileSync(join(last, faults.shows), "")
          return ""
        }
        case "ditto":
          copies++
          cpSync(args[0]!, (app = last), { recursive: true })
          if (copies > 1 && faults.dies) pids = []
          if (copies > 1 && faults.restarts) pids = [99]
          return ""
        case "codesign":
          if (args[0] !== "--verify") return faults.codesign ?? "Signature=adhoc\nSealed Resources=none"
          if (faults.brokenSeal) throw new Error("the seal is broken")
          return ""
        case "arch":
          if (faults.cannot?.includes(args[0]!)) throw new Error("Bad CPU type")
          return ""
        case "plutil":
          return JSON.stringify(last.startsWith(app) ? { ...right, ...faults.plist } : words)
        case "lipo":
          return faults.cpu ?? "arm64"
        case "vtool":
          return `  minos ${faults.oldest ?? "13.3"}`
        case "otool":
          return `x:\n\t${faults.library ?? "/usr/lib/libSystem.B.dylib"} (compatibility version 1.0.0, current version 1.0.0)`
        case "ps":
          return pids.map((pid) => `${pid} ${join(app, "Contents/MacOS/h7-server")}`).join("\n")
        case "h7-server":
          return faults.says ?? "h7-server 1.2.3"
        default:
          return ""
      }
    }
    const tried: string[] = []
    const target = "aarch64-apple-darwin"
    const failed = await check({ version: "1.2.3", target, folder: out, installers: [installer("dmg", dmg)] }, (line) => lines.push(line), {
      host: faults.host ?? target,
      run,
      async tryApp(path, { meanwhile }) {
        tried.push(path)
        pids = Array.from({ length: faults.servers ?? 1 }, (_, i) => i + 1)
        await meanwhile?.("/home", {})
        if (!faults.stays) pids = []
        return "smoke: ok"
      },
      answers: async () => pids.length > 0,
    }).then(() => undefined, (error: Error) => error)
    // Whatever happened, the image is closed and nothing stays unpacked.
    expect(mounted).toBe(0)
    if (app) expect(existsSync(app)).toBe(false)
    if (failed) throw failed
    return { said: lines.join("\n"), tried, copies }
  }

  test("a good .dmg passes: its app is copied, run and replaced while its server runs", async () => {
    const { said, tried, copies } = await checked()
    expect(tried).toEqual([expect.stringMatching(/My Apps\/H7\.app\/Contents\/MacOS\/h7-desktop$/)])
    expect(copies).toBe(2)
    expect(said).toContain("it runs, with the server beside it: smoke: ok")
  })

  const wrong: [string, Faults, string][] = [
    ["shows more than the app", { shows: "notes" }, "notes, not H7.app and Applications"],
    ["lacks the server", { without: "Contents/MacOS/h7-server" }, "Contents/MacOS/h7-server is missing"],
    ["says another version", { plist: { CFBundleVersion: "0" } }, "CFBundleVersion is"],
    ["has programs that may not run", { closed: true }, "Contents/MacOS/h7-server is not executable"],
    ["is for the other processor", { cpu: "x86_64" }, "is for x86_64, not arm64"],
    ["needs a newer macOS", { oldest: "14.0" }, "needs macOS 14.0"],
    ["needs a library of the machine that built it", { library: "/opt/homebrew/lib/a.dylib" }, "needs /opt/homebrew/lib/a.dylib"],
    ["has a broken seal", { codesign: "Signature=adhoc\nSealed Resources version=2", brokenSeal: true }, "the seal is broken"],
    ["has a server of another version", { says: "h7-server 1.2.2" }, 'says "h7-server 1.2.2"'],
    ["does not run on a Mac of its own kind", { cannot: ["-arm64"] }, "was not run"],
    ["starts no server of its own", { servers: 0 }, "0 servers run"],
    ["starts two servers", { servers: 2 }, "2 servers run"],
    ["loses its server when it is replaced", { dies: true }, "after the app was replaced"],
    ["gets another server when it is replaced", { restarts: true }, "did not live through"],
    ["leaves its server", { stays: true }, "still runs after it was stopped"],
  ]
  for (const [what, faults, message] of wrong) {
    test(`a .dmg whose app ${what} does not pass`, async () => {
      await expect(checked(faults)).rejects.toThrow(message)
    })
  }

  test("only an app for the other processor may go without being run", async () => {
    const { said, tried } = await checked({ host: "x86_64-apple-darwin", cannot: ["-arm64"] })
    expect(tried).toEqual([])
    expect(said).toContain("NOT RUN: this Mac cannot run arm64 programs")
  })
}

if (process.platform === "darwin") {
  test("our Info.plist gives a reason for each thing macOS asks about", () => {
    const words = Object.entries(readPlist(join(import.meta.dir, "Info.plist")))
    // Without one, macOS refuses these to all that runs under H7, unasked.
    const asked = ["AppleEvents", "BluetoothAlways", "Calendars", "CalendarsFullAccess", "Camera", "Contacts", "DesktopFolder", "DocumentsFolder", "DownloadsFolder", "LocalNetwork", "Microphone", "NetworkVolumes", "PhotoLibrary", "Reminders", "RemindersFullAccess", "RemovableVolumes", "SpeechRecognition"]
    expect(words.map(([key]) => key).sort()).toEqual(asked.map((name) => `NS${name}UsageDescription`).sort())
    for (const [key, value] of words) {
      expect(key).toEndWith("UsageDescription")
      expect(value).toMatch(/^[A-Z].+\.$/)
    }
  })

  test("a process is found by its program's whole path", () => {
    const sleeper = Bun.spawn(["/bin/sleep", "30"])
    try {
      expect(processesOf("/bin/sleep")).toContain(sleeper.pid)
      expect(processesOf("sleep")).not.toContain(sleeper.pid)
    } finally {
      sleeper.kill()
    }
  })
}
