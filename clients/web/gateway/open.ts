// `h7 web --open`: the link in the default browser. Only when asked:
// without --open nothing is opened.
//
// The link holds the token, and a program's arguments are not secret: on
// Linux every local user can read /proc/<pid>/cmdline, of xdg-open and of
// the browser it starts. So, as Jupyter does, the browser is given a file
// instead: a page only this user can read (0600, in a 0700 folder) that
// sends the browser on to the link. The file goes when `h7 web` stops.

import { spawn } from "node:child_process"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

/** The program that opens `target` (a file or a link) in the default browser, and its arguments. */
export function opener(target: string, platform: NodeJS.Platform = process.platform): [string, string[]] {
  // ShellExecute through url.dll: no console window.
  if (platform === "win32") return ["rundll32.exe", ["url.dll,FileProtocolHandler", target]]
  if (platform === "darwin") return ["open", [target]]
  return ["xdg-open", [target]]
}

const attribute = (text: string) =>
  text.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;")

/** The page that sends the browser on to `url`. */
export function redirectPage(url: string): string {
  const href = attribute(url)
  // In a script, "<" as \u003c: nothing in the link can end the script element.
  const script = JSON.stringify(url).replace(/</g, "\\u003c")
  return `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="referrer" content="no-referrer">
<meta http-equiv="refresh" content="0;url=${href}">
<title>H7</title>
<script>location.replace(${script})</script>
</head>
<body><p><a href="${href}">Open H7</a></p></body>
</html>
`
}

/** Writes the redirect page for `url` where only this user can read it; `remove` deletes it. */
export function redirectFile(url: string, dir: string = tmpdir()): { file: string; remove: () => void } {
  // mkdtemp makes the folder 0700; the file is 0600 besides.
  const folder = mkdtempSync(join(dir, "h7-web-"))
  const file = join(folder, "open.html")
  writeFileSync(file, redirectPage(url), { mode: 0o600, flag: "wx" })
  return { file, remove: () => rmSync(folder, { recursive: true, force: true }) }
}

/**
 * Opens `url`, hidden and detached, through a redirect file: the token is
 * never in a program's arguments. Says why when it cannot. Returns what
 * deletes the file; call it when the gateway stops.
 */
export function openBrowser(url: string, say: (line: string) => void = () => undefined): () => void {
  let redirect: { file: string; remove: () => void }
  try {
    redirect = redirectFile(url)
  } catch (error) {
    say(`h7 web: could not open a browser (${(error as Error).message}); open the link yourself`)
    return () => undefined
  }
  const [program, args] = opener(redirect.file)
  try {
    const child = spawn(program, args, { detached: true, stdio: "ignore", windowsHide: true })
    child.on("error", (error) => say(`h7 web: could not open a browser (${error.message}); open the link yourself`))
    child.unref()
  } catch (error) {
    say(`h7 web: could not open a browser (${(error as Error).message}); open the link yourself`)
  }
  return redirect.remove
}
