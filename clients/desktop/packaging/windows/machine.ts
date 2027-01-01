// What the Windows check does to the machine and reads from it. A test puts
// another one in its place, so the check itself runs anywhere.

import { spawn, spawnSync } from "node:child_process"
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"

import { DESKTOP } from "../../scripts/installers"
import { answers, pair, serve, stopServer } from "../../scripts/server"
import { type Env, trialHome, tryApp } from "../../scripts/try_app"

export interface State {
  /** H7's line in the list of installed apps. */
  entry?: { name: string; version: string; folder: string; uninstall: string }
  /** The registry key with the folder it was installed into last. */
  remembered: boolean
  /** The shortcuts called H7 in the Start menu and on the desktop. */
  links: { path: string; target: string }[]
  /** The folder of the app's own data (WebView2's), if there is one. */
  data?: string
  processes: { pid: number; path: string; window: boolean }[]
  /** How many programs of WebView2 run on the app's data. */
  browsers: number
}

export interface Machine {
  /** How long to wait for something that takes a moment, in ms. */
  patience: number
  state(): State
  /** Runs an installer to its end; `args` go to it as they are. */
  run(file: string, args: string): { code: number; said: string }
  tryApp(app: string, version: string, meanwhile: (home: string, env: Env) => Promise<void>): Promise<string>
  /** Opens the app as a user does. */
  openApp(app: string, env: Env): { stop(): void }
  /** Starts an h7-server on a home of its own in `folder` and waits until it answers. */
  startServer(path: string, folder: string): Promise<{ answers(): Promise<boolean>; stop(): Promise<void> }>
}

/** The names the installer uses (installer.nsi: PRODUCTNAME, MANUFACTURER, BUNDLEID). */
export function names(): { product: string; publisher: string; id: string } {
  const config = JSON.parse(readFileSync(join(DESKTOP, "src-tauri", "tauri.conf.json"), "utf8")) as {
    productName: string
    identifier: string
    bundle: { publisher: string }
  }
  return { product: config.productName, publisher: config.bundle.publisher, id: config.identifier }
}

// For Windows PowerShell 5.1, which every Windows has. Values come in as
// variables and go out as base64, so no quoting and no code page is in the way.
export const STATE = String.raw`
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$entry = $null
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\' + $env:H7_CHECK_PRODUCT
if (Test-Path -LiteralPath $key) {
  $found = Get-ItemProperty -LiteralPath $key
  $entry = @{ name = [string]$found.DisplayName; version = [string]$found.DisplayVersion; folder = [string]$found.InstallLocation; uninstall = [string]$found.UninstallString }
}
$shell = New-Object -ComObject WScript.Shell
$links = @(foreach ($place in 'Programs', 'DesktopDirectory') {
  $link = Join-Path ([Environment]::GetFolderPath($place, 'DoNotVerify')) ($env:H7_CHECK_PRODUCT + '.lnk')
  if (Test-Path -LiteralPath $link) { @{ path = $link; target = [string]$shell.CreateShortcut($link).TargetPath } }
})
$data = @(foreach ($place in 'LocalApplicationData', 'ApplicationData') {
  $folder = Join-Path ([Environment]::GetFolderPath($place, 'DoNotVerify')) $env:H7_CHECK_ID
  if (Test-Path -LiteralPath $folder) { $folder }
})
$windows = @(Get-Process | Where-Object { $_.MainWindowHandle -ne 0 } | ForEach-Object { $_.Id })
$all = @(Get-CimInstance Win32_Process)
$processes = @($all | Where-Object { $_.ExecutablePath } | ForEach-Object {
  @{ pid = [int]$_.ProcessId; path = [string]$_.ExecutablePath; window = ($windows -contains [int]$_.ProcessId) }
})
$browsers = @($all | Where-Object { $_.Name -eq 'msedgewebview2.exe' -and $_.CommandLine -and $_.CommandLine.Contains($env:H7_CHECK_ID) })
$state = @{
  entry = $entry
  remembered = [bool](Test-Path -LiteralPath ('HKCU:\Software\' + $env:H7_CHECK_PUBLISHER + '\' + $env:H7_CHECK_PRODUCT))
  links = $links
  data = $data
  processes = $processes
  browsers = $browsers.Count
}
[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $state -Compress -Depth 4)))
`

// Start-Process hands the arguments on as they are; the handle has to be
// asked for early, or the exit code is lost.
export const RUN = String.raw`
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$process = Start-Process -FilePath $env:H7_CHECK_FILE -ArgumentList $env:H7_CHECK_ARGS -WorkingDirectory $env:H7_CHECK_CWD -NoNewWindow -PassThru
$null = $process.Handle
if (-not $process.WaitForExit(180000)) { $process.Kill(); throw 'it did not end within 180 s' }
'ended with ' + $process.ExitCode
`

function powershell(script: string, env: Env): string {
  const code = Buffer.from(script, "utf16le").toString("base64")
  const done = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", code], {
    env: { ...process.env, ...env },
    encoding: "utf8",
    timeout: 240_000,
    maxBuffer: 1 << 26,
    windowsHide: true,
  })
  if (done.status !== 0) throw new Error(`PowerShell failed (${done.error?.message ?? done.status ?? done.signal}): ${done.stderr}`)
  return done.stdout.trim()
}

/** STATE's answer. */
export function readState(base64: string): State {
  const { entry, data, ...rest } = JSON.parse(Buffer.from(base64, "base64").toString("utf8")) as Omit<State, "entry" | "data"> & {
    entry: State["entry"] | null
    data: string[]
  }
  return { ...rest, ...(entry ? { entry } : {}), ...(data.length > 0 ? { data: data.join(" and ") } : {}) }
}

/** RUN's answer: the exit code is its last line, what the installer said comes before it. */
export function readRun(output: string): { code: number; said: string } {
  const match = /^([\s\S]*)ended with (-?\d+)\s*$/.exec(output)
  if (!match) throw new Error(`no exit code in: ${output}`)
  return { code: Number(match[2]), said: match[1]!.trim() }
}

export function windowsMachine(): Machine {
  const { product, publisher, id } = names()
  return {
    patience: 60_000,
    state: () => readState(powershell(STATE, { H7_CHECK_PRODUCT: product, H7_CHECK_PUBLISHER: publisher, H7_CHECK_ID: id })),
    // Not in the app's folder: Windows deletes no folder a program is in.
    run: (file, args) => readRun(powershell(RUN, { H7_CHECK_FILE: file, H7_CHECK_ARGS: args, H7_CHECK_CWD: dirname(dirname(file)) })),
    tryApp: (app, version, meanwhile) => tryApp(app, { version, meanwhile }),
    openApp(app, env) {
      const child = spawn(app, [], { env, cwd: dirname(dirname(app)), stdio: "ignore" })
      child.on("error", (error) => console.error(`${app}: ${error.message}`))
      child.unref()
      return { stop: () => void (child.exitCode === null && child.signalCode === null && child.kill()) }
    },
    async startServer(path, folder) {
      const { home, env } = trialHome(folder)
      await pair(path, home)
      const child = spawn(path, serve(home), { env, cwd: home, stdio: "ignore", windowsHide: true })
      let ended: string | undefined
      child.on("error", (error) => (ended = error.message))
      child.on("exit", (code) => (ended = `it ended with ${code}`))
      child.unref()
      const deadline = Date.now() + 30_000
      while (!(await answers(home).catch(() => false))) {
        if (ended !== undefined || Date.now() > deadline) {
          child.kill()
          throw new Error(`${path} does not answer: ${ended ?? "30 s have passed"}`)
        }
        await Bun.sleep(100)
      }
      return { answers: () => answers(home), stop: () => stopServer(home) }
    },
  }
}
