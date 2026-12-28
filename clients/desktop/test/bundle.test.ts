// What tauri packs, against what start.rs and packaging/ count on.

import { expect, test } from "bun:test"
import { existsSync, readdirSync, readFileSync } from "node:fs"
import { basename, join } from "node:path"

import { DESKTOP, GLIBC_FLOOR, KINDS, ROOT, type System } from "../scripts/installers"

const TAURI = join(DESKTOP, "src-tauri")
const text = (path: string) => readFileSync(join(DESKTOP, path), "utf8")
const conf = (name = "") => JSON.parse(text(`src-tauri/tauri.${name}conf.json`)) as any
const SYSTEMS = ["windows", "macos", "linux"] as const satisfies readonly System[]

test("h7-server is packed beside the app, under the name start.rs looks for", () => {
  const { externalBin, active } = conf("package.").bundle
  expect(active).toBe(true)
  // tauri takes the target's name off and puts it into the app's own folder.
  expect(externalBin.map((path: string) => basename(path))).toEqual(["h7-server"])
  expect(text("src-tauri/src/start.rs")).toContain('format!("h7-server{}", std::env::consts::EXE_SUFFIX)')
})

test("a plain build needs none of the packed files", () => {
  // tauri-build looks for these in every cargo build.
  for (const name of ["", "windows.", "macos.", "linux."]) {
    const { bundle } = conf(name)
    expect(bundle.externalBin).toBeUndefined()
    expect(bundle.resources).toBeUndefined()
    expect(bundle.active ?? false).toBe(false)
  }
})

test("each system makes the installers it is said to", () => {
  // `app` is what goes into the dmg.
  for (const system of SYSTEMS) expect(conf(`${system}.`).bundle.targets.filter((kind: string) => kind !== "app")).toEqual([...KINDS[system]])
})

test("the files the configs name are there", () => {
  const { bundle } = conf()
  const { windows } = conf("windows.").bundle
  const { linux, icon } = conf("linux.").bundle
  const files = [...bundle.icon, ...icon, windows.nsis.installerIcon, windows.nsis.uninstallerIcon, windows.nsis.installerHooks, linux.deb.desktopTemplate]
  expect(files.filter((path) => !existsSync(join(TAURI, path)))).toEqual([])
  const staged = Object.keys(conf("package.").bundle.resources)
  // The names packaging/<system>/check.ts looks for.
  expect(Object.values(conf("package.").bundle.resources)).toEqual(["LICENSE.txt", "THIRD-PARTY.txt"])
  for (const path of Object.values(linux.deb.files)) expect(staged).toContain(path as string)
  const used = new Set(files.map((path) => basename(path)))
  expect(readdirSync(join(TAURI, "icons")).filter((name) => !used.has(name))).toEqual([])
})

test("installing needs no administrator, and nothing signs", () => {
  const { windows } = conf("windows.").bundle
  expect(windows.nsis.installMode).toBe("currentUser")
  // The README says it is fetched where Windows has none; without it no window opens.
  expect(windows.webviewInstallMode.type).toBe("downloadBootstrapper")
  for (const key of ["certificateThumbprint", "signCommand", "digestAlgorithm"]) expect(windows[key]).toBeUndefined()
  expect(conf("macos.").bundle.macOS.signingIdentity).toBeUndefined()
  expect(conf().bundle.createUpdaterArtifacts).toBeUndefined()
})

/** The hooks without comments, blank lines and indents. */
const hooks = text("packaging/windows/hooks.nsh").split(/\r?\n/).map((line) => line.trim()).filter((line) => line !== "" && !line.startsWith(";")).join("\n")
/** The lines of one macro. */
const macro = (name: string) => new RegExp(`^!macro ${name}\\b.*\\n([^]*?)^!macroend$`, "m").exec(hooks)![1]!

test("the Windows hooks close the app before the server, by whole path only", () => {
  for (const hook of ["PREINSTALL", "PREUNINSTALL"]) expect(hooks).toMatch(new RegExp(`!macro NSIS_HOOK_${hook}\\s+!insertmacro StopH7\\s+!macroend`))
  const closed = [...hooks.matchAll(/!insertmacro H7Close "(.+)"/g)].map((match) => match[1])
  expect(closed).toEqual(["$INSTDIR\\${MAINBINARYNAME}.exe", "$INSTDIR\\h7-server.exe"])
  expect(hooks).not.toMatch(/taskkill|KillProcess|FindProcess/i)
})

test("Windows lists the app under a name that is not the terminal H7's", () => {
  // winget takes an installed app for the package with its name and publisher.
  const package_ = readFileSync(join(ROOT, "packaging/winget/hkfe.H7.locale.en-US.yaml"), "utf8")
  const hooks = text("packaging/windows/hooks.nsh").replace(/^\s*;.*$/gm, "")
  const shown = /!macro NSIS_HOOK_POSTINSTALL\s+WriteRegStr SHCTX "\$\{UNINSTKEY\}" "DisplayName" "(.+)"/.exec(hooks)?.[1]
  expect(shown).toBe("H7 Desktop")
  expect(/^PackageName: (.+?)\s*$/m.exec(package_)?.[1]).not.toBe(shown)
})

test("the Windows hooks ask first, and go on only when both programs have ended", () => {
  const stop = macro("StopH7")
  const steps = [
    '!insertmacro H7Look "$INSTDIR\\${MAINBINARYNAME}.exe"\nStrCpy $H7App $H7State',
    '!insertmacro H7Look "$INSTDIR\\h7-server.exe"\nStrCpy $H7Server $H7State',
    '${If} $H7App == "denied"\n${OrIf} $H7Server == "denied"\n!insertmacro H7Stop ',
    '${If} $H7App == "running"\n${OrIf} $H7Server == "running"\n${IfNot} ${Silent}\n${AndIf} $PassiveMode <> 1\n${If} $H7Server == "running"',
    '${If} $H7App == "none"\nStrCpy $H7Words "H7\'s window is closed, but its server still runs',
    "!insertmacro H7Close",
    '!insertmacro H7Look "$INSTDIR\\${MAINBINARYNAME}.exe"\nStrCpy $H7App $H7State\n!insertmacro H7Look "$INSTDIR\\h7-server.exe"\n${If} $H7App != "none"\n${OrIf} $H7State != "none"\n!insertmacro H7Stop ',
  ]
  let at = 0
  for (const step of steps) {
    const found = stop.indexOf(step, at)
    expect(found, step).toBeGreaterThanOrEqual(at)
    at = found + step.length
  }
  // Cancel leaves all as it is, in each question.
  const questions = [...stop.matchAll(/MessageBox MB_OKCANCEL.*\n.*/g)].map(([lines]) => lines)
  expect(questions).toHaveLength(2)
  for (const question of questions) expect(question).toMatch(/ IDCANCEL`\n!insertmacro H7Stop /)
  expect(questions[0]).toContain("$H7Words$\\n$\\nThreads that are working stop")
  expect(macro("H7Stop")).toMatch(/\nAbort "\$\{message\}"\n$/)
})

test("uninstalling deletes the window's data again while the browser holds it", () => {
  const after = macro("NSIS_HOOK_POSTUNINSTALL")
  // Only where the person ticked it, and never in an update.
  expect(after).toStartWith("${If} $DeleteAppDataCheckboxState = 1\n${AndIf} $UpdateMode <> 1\n${For} $0 1 40\n")
  expect(after).toContain('Sleep 250\nRmDir /r "$LOCALAPPDATA\\${BUNDLEID}"\n${Next}')
  expect([...hooks.matchAll(/^(RmDir|Delete)\b.*$/gim)]).toHaveLength(1)
})

test("a newer Windows installer goes over the older one unless told otherwise", () => {
  expect(hooks).toContain("!define MUI_CUSTOMFUNCTION_GUIINIT H7PreferUpdate\n")
  // 1: the installer is newer; 2: the page's second choice, "Do not uninstall".
  expect(macro("NSIS_HOOK_PREFINISHPAGE")).toContain("${If} $VersionCompareResult = 1\nStrCpy $ReinstallPageCheck 2\n${EndIf}")
})

test("the Debian package has a name of its own and says what it is", () => {
  const { productName, bundle } = conf("linux.")
  expect(productName).toBe("h7-desktop")
  expect(bundle.linux.deb.files["/usr/share/doc/h7-desktop/copyright"]).toBeDefined()
  // What tauri does not find out by itself: the oldest that works, and what else the programs link.
  expect(bundle.linux.deb.depends).toEqual([`libc6 (>= ${GLIBC_FLOOR})`, "libwebkit2gtk-4.1-0 (>= 2.40)", "libdbus-1-3", "libgcc-s1", "libstdc++6"])
  const { longDescription } = conf().bundle
  // tauri writes one line of the control file per line.
  for (const line of longDescription.split("\n")) expect(line.length).toBeLessThan(80)
})
